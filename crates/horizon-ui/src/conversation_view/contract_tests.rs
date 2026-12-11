use egui::epaint::{ClippedShape, Shape};
use egui::{
    Context, Event, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, RawInput, Rect, TouchPhase, Vec2,
};
use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockId, CodeToken, ConversationDocument, ConversationDocumentBuilder, DocumentLimits,
    Embed, EmbedKind, Inline, ListItem, Node, StatusLine, TokenClass, ToolCall,
};

use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::ResolvedTheme;

use super::style::{COLUMN_EM, ConversationMetrics, text_layout};
use super::tests::{linked, plain, run_frame, test_ctx};
use super::{
    BlockAlign, ConversationAction, ConversationView, ConversationViewOptions, ConversationViewOutput, EmbedPainter,
};

struct FrameResult {
    output: ConversationViewOutput,
    shapes: Vec<ClippedShape>,
}

fn run_frame_with_events(
    ctx: &Context,
    size: Vec2,
    events: Vec<Event>,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    options: ConversationViewOptions,
) -> FrameResult {
    let mut output = ConversationViewOutput::default();
    let full = ctx
        .run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                events,
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    output = view.show(ui, doc, options);
                });
            },
        )
        .discard_textures();
    FrameResult {
        output,
        shapes: full.shapes,
    }
}

fn click_at(
    ctx: &Context,
    size: Vec2,
    pos: Pos2,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    options: ConversationViewOptions,
) -> FrameResult {
    let _ = run_frame_with_events(
        ctx,
        size,
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
        view,
        doc,
        options,
    );
    run_frame_with_events(
        ctx,
        size,
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
        view,
        doc,
        options,
    )
}

fn collect_text_shapes(shapes: &[ClippedShape], out: &mut Vec<(Rect, String)>) {
    fn visit(shape: &Shape, out: &mut Vec<(Rect, String)>) {
        match shape {
            Shape::Text(text_shape) => {
                let rect = Rect::from_min_size(text_shape.pos, text_shape.galley.size());
                out.push((rect, text_shape.galley.text().to_owned()));
            }
            Shape::Vec(children) => {
                for child in children {
                    visit(child, out);
                }
            }
            _ => {}
        }
    }

    for clipped in shapes {
        visit(&clipped.shape, out);
    }
}

fn painted_texts(shapes: &[ClippedShape]) -> Vec<String> {
    let mut items = Vec::new();
    collect_text_shapes(shapes, &mut items);
    items.into_iter().map(|(_, text)| text).collect()
}

fn painted_elided_ellipsis(shapes: &[ClippedShape]) -> bool {
    fn visit(shape: &Shape) -> bool {
        match shape {
            Shape::Text(text_shape) => {
                text_shape.galley.elided
                    && text_shape
                        .galley
                        .rows
                        .first()
                        .and_then(|row| row.glyphs.last())
                        .is_some_and(|glyph| glyph.chr == '…')
            }
            Shape::Vec(children) => children.iter().any(visit),
            _ => false,
        }
    }

    shapes.iter().any(|clipped| visit(&clipped.shape))
}

fn find_text_rect(shapes: &[ClippedShape], needle: &str) -> Option<Rect> {
    let mut items = Vec::new();
    collect_text_shapes(shapes, &mut items);
    items
        .into_iter()
        .find(|(_, text)| text.contains(needle))
        .map(|(rect, _)| rect)
}

#[test]
fn column_width_is_capped_at_40_em_and_720_at_auto_size_and_centered() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(
                "Long reading line that fills the centered conversation column across narrow and wide viewports.",
            )])]),
        }],
        status: None,
        revision: 1,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };

    for width in [476.0_f32, 600.0, 700.0, 740.0, 936.0, 1280.0, 1920.0, 2000.0, 2560.0] {
        for zoom in [0.75_f32, 1.0, 1.5] {
            let ctx = test_ctx();
            let mut view = ConversationView::new(100);
            let options = ConversationViewOptions {
                zoom,
                ..ConversationViewOptions::default()
            };
            let mut out = ConversationViewOutput::default();
            let _ = ctx
                .run_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 900.0))),
                        ..RawInput::default()
                    },
                    |ui| {
                        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                            out = view.show(ui, &doc, options);
                        });
                    },
                )
                .discard_textures();
            assert!(out.visible_block_count > 0);

            let layout = view.last_layout();
            let col = layout.column_rect.expect("column rect measured");
            let expected = text_layout(width, zoom);
            assert!(
                col.width() <= COLUMN_EM * expected.body_size + 0.5,
                "width={width}, factor={zoom}: column width {} exceeded 40 em ({})",
                col.width(),
                COLUMN_EM * expected.body_size
            );
            assert!(
                (col.width() - expected.column_width).abs() <= 1.0,
                "width={width}, factor={zoom}: column width {} differed from expected {}",
                col.width(),
                expected.column_width
            );
            if (zoom - 1.0).abs() < f32::EPSILON {
                assert!(
                    col.width() <= 720.0 + 0.5,
                    "width={width}: automatic column width {} exceeded 720",
                    col.width()
                );
                if width >= 774.0 {
                    assert!(
                        (col.width() - 720.0).abs() <= 1.0,
                        "width={width}: wide panel should use 720 pt column, got {}",
                        col.width()
                    );
                }
            }
            let center_delta = (col.center().x - layout.scroll_rect.center().x).abs();
            assert!(
                center_delta <= 1.0,
                "width={width}, factor={zoom}: column center {} differed from panel center {} by {center_delta}",
                col.center().x,
                layout.scroll_rect.center().x
            );
        }
    }
}

#[test]
fn auto_body_size_follows_view_width_steps_and_ignores_canvas_zoom() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain("Automatic body size probe line.")])]),
        }],
        status: None,
        revision: 1,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };

    let find_probe_font_size = |shapes: &[ClippedShape]| -> f32 {
        fn visit(shape: &Shape) -> Option<f32> {
            match shape {
                Shape::Text(text) if text.galley.job.text.contains("Automatic body size probe") => {
                    Some(text.galley.job.sections[0].format.font_id.size)
                }
                Shape::Vec(children) => children.iter().find_map(visit),
                _ => None,
            }
        }
        shapes
            .iter()
            .find_map(|cs| visit(&cs.shape))
            .expect("probe paragraph painted")
    };

    for (width, expected_body) in [
        (476.0_f32, 15.0_f32),
        (687.0, 15.0),
        (688.0, 16.0),
        (730.0, 16.0),
        (731.0, 17.0),
        (773.0, 17.0),
        (774.0, 18.0),
        (936.0, 18.0),
        (1816.0, 18.0),
    ] {
        for ppp in [0.5_f32, 1.0, 2.0] {
            let ctx = test_ctx();
            let mut view = ConversationView::new(101);
            let output = ctx
                .run_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 400.0))),
                        viewports: std::iter::once((
                            egui::ViewportId::ROOT,
                            egui::ViewportInfo {
                                native_pixels_per_point: Some(ppp),
                                ..Default::default()
                            },
                        ))
                        .collect(),
                        ..RawInput::default()
                    },
                    |ui| {
                        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                            let _ = view.show(ui, &doc, ConversationViewOptions::default());
                        });
                    },
                )
                .discard_textures();
            let painted_size = find_probe_font_size(&output.shapes);
            assert!(
                (painted_size - expected_body).abs() < 1e-4,
                "width={width}, ppp={ppp}: expected body size {expected_body}, got {painted_size}"
            );
        }
    }
}

#[test]
fn panel_resize_from_600_to_900_keeps_first_visible_block() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let blocks: Vec<Block> = (1..=40_u64)
        .map(|i| Block {
            id: BlockId::new(i),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&format!(
                "Block {i:02}: tide-pool panel resize anchor check across automatic body size steps."
            ))])]),
        })
        .collect();
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks,
        status: None,
        revision: 1,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };

    let mut view = ConversationView::new(102);
    let options = ConversationViewOptions::default();
    let _ = run_frame(&ctx, Vec2::new(600.0, 500.0), &mut view, &doc, options);
    let _ = view.scroll_to_block(BlockId::new(20), BlockAlign::Top);
    let _ = run_frame(&ctx, Vec2::new(600.0, 500.0), &mut view, &doc, options);
    let settled = run_frame(&ctx, Vec2::new(600.0, 500.0), &mut view, &doc, options);
    let anchored = settled.first_visible_block.expect("first visible block settled");
    assert_eq!(anchored, BlockId::new(20));

    for width in [
        620.0_f32, 687.0, 688.0, 710.0, 730.0, 731.0, 760.0, 773.0, 774.0, 820.0, 900.0,
    ] {
        let out = run_frame(&ctx, Vec2::new(width, 500.0), &mut view, &doc, options);
        assert_eq!(
            out.first_visible_block,
            Some(anchored),
            "width={width}: first visible block drifted from {anchored:?} to {:?}",
            out.first_visible_block
        );
    }
}

#[test]
fn resizing_wide_panel_above_774_does_zero_text_layout() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![
            Block {
                id: BlockId::new(1),
                body: BlockBody::Person(vec![Node::Paragraph(vec![plain("Check wide panel resize cost.")])]),
            },
            Block {
                id: BlockId::new(2),
                body: BlockBody::Agent(vec![
                    Node::Heading {
                        level: 2,
                        text: vec![plain("Wide resize check")],
                    },
                    Node::Paragraph(vec![plain(
                        "A panel wider than 774 points keeps an 18 point body and a 720 point column.",
                    )]),
                ]),
            },
        ],
        status: None,
        revision: 1,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };

    let mut view = ConversationView::new(103);
    let options = ConversationViewOptions::default();
    let run_borderless = |view: &mut ConversationView, width: f32| {
        let _ = ctx
            .run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 600.0))),
                    ..RawInput::default()
                },
                |ui| {
                    egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                        let _ = view.show(ui, &doc, options);
                    });
                },
            )
            .discard_textures();
    };
    run_borderless(&mut view, 936.0);
    run_borderless(&mut view, 936.0);
    view.reset_layout_stats();

    for width in [1000.0_f32, 1280.0, 1816.0, 800.0, 774.0] {
        run_borderless(&mut view, width);
        assert_eq!(
            view.last_frame_shaped_galleys(),
            0,
            "width={width}: wide resize above 774 pt must shape zero galleys"
        );
        assert_eq!(
            view.layout_stats().misses,
            0,
            "width={width}: wide resize above 774 pt must record zero cache misses"
        );
    }
}

#[test]
fn tool_run_click_toggles_open_and_closed_and_respects_default_setting() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let block_id = BlockId::new(20);
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: block_id,
            body: BlockBody::ToolRun(vec![
                ToolCall {
                    name: "Read".to_owned(),
                    argument: "crates/tide-core/src/table.rs".to_owned(),
                    preview: vec!["Read 212 lines".to_owned()],
                },
                ToolCall {
                    name: "Bash".to_owned(),
                    argument: "cargo test -p tide-core".to_owned(),
                    preview: vec!["test result: ok. 3 passed".to_owned()],
                },
            ]),
        }],
        status: None,
        revision: 1,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };

    let ctx = test_ctx();
    let mut view = ConversationView::new(101);
    let size = Vec2::new(1280.0, 900.0);
    let collapsed_opts = ConversationViewOptions::default();

    // Collapsed by default: summary pill visible, call argument/preview hidden.
    let frame1 = run_frame_with_events(&ctx, size, Vec::new(), &mut view, &doc, collapsed_opts);
    let texts1 = painted_texts(&frame1.shapes);
    assert!(texts1.iter().any(|t| t.contains("2 tool calls")));
    assert!(!texts1.iter().any(|t| t.contains("crates/tide-core/src/table.rs")));
    assert!(!texts1.iter().any(|t| t.contains("Read 212 lines")));
    let collapsed_height = frame1.output.total_height;

    // First click opens the list and emits ToolRunToggled { expanded: true }.
    let pill_rect = find_text_rect(&frame1.shapes, "2 tool calls").expect("tool summary pill rect");
    let click1 = click_at(&ctx, size, pill_rect.center(), &mut view, &doc, collapsed_opts);
    assert_eq!(
        click1.output.actions,
        vec![ConversationAction::ToolRunToggled {
            block_id,
            expanded: true,
        }]
    );
    assert!(view.is_tool_run_expanded(block_id, false));

    // Next frame renders name, argument, and preview for each tool call.
    let expanded_frame = run_frame_with_events(&ctx, size, Vec::new(), &mut view, &doc, collapsed_opts);
    let expanded_texts = painted_texts(&expanded_frame.shapes);
    assert!(expanded_texts.iter().any(|t| t.contains("Read")));
    assert!(
        expanded_texts
            .iter()
            .any(|t| t.contains("crates/tide-core/src/table.rs"))
    );
    assert!(expanded_texts.iter().any(|t| t.contains("Read 212 lines")));
    assert!(expanded_texts.iter().any(|t| t.contains("Bash")));
    assert!(expanded_texts.iter().any(|t| t.contains("cargo test -p tide-core")));
    assert!(expanded_texts.iter().any(|t| t.contains("test result: ok. 3 passed")));
    assert!(expanded_frame.output.total_height > collapsed_height + 40.0);

    // Second click closes the list and emits ToolRunToggled { expanded: false }.
    let click2 = click_at(&ctx, size, pill_rect.center(), &mut view, &doc, collapsed_opts);
    assert_eq!(
        click2.output.actions,
        vec![ConversationAction::ToolRunToggled {
            block_id,
            expanded: false,
        }]
    );
    assert!(!view.is_tool_run_expanded(block_id, false));

    let closed_frame = run_frame_with_events(&ctx, size, Vec::new(), &mut view, &doc, collapsed_opts);
    let closed_texts = painted_texts(&closed_frame.shapes);
    assert!(!closed_texts.iter().any(|t| t.contains("crates/tide-core/src/table.rs")));
    assert!(!closed_texts.iter().any(|t| t.contains("Read 212 lines")));

    // With expand_tool_runs_by_default = true, calls show immediately on frame 1.
    let mut expanded_view = ConversationView::new(102);
    let expanded_opts = ConversationViewOptions {
        expand_tool_runs_by_default: true,
        ..ConversationViewOptions::default()
    };
    let default_open = run_frame_with_events(&ctx, size, Vec::new(), &mut expanded_view, &doc, expanded_opts);
    let default_texts = painted_texts(&default_open.shapes);
    assert!(
        default_texts
            .iter()
            .any(|t| t.contains("crates/tide-core/src/table.rs"))
    );
    assert!(default_texts.iter().any(|t| t.contains("Read 212 lines")));
}

#[test]
fn status_line_is_single_line_fixed_height_pinned_below_scroll_with_ellipsis() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(103);
    let size = Vec2::new(1280.0, 900.0);
    let options = ConversationViewOptions::default();

    let mut doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain("First response block.")])]),
        }],
        status: Some(StatusLine {
            text: "Running workspace tests".to_owned(),
        }),
        revision: 1,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };

    let metrics = ConversationMetrics::for_view(size.x, options.zoom, ResolvedTheme::Dark);
    let _ = run_frame_with_events(&ctx, size, Vec::new(), &mut view, &doc, options);
    let short_layout = view.last_layout();
    let short_status = short_layout.status_rect.expect("status line painted");
    assert!((short_status.min.y - short_layout.scroll_rect.max.y).abs() <= 0.5);
    assert!((short_status.max.y - short_layout.full_rect.max.y).abs() <= 0.5);
    assert!((short_status.height() - metrics.status_height).abs() <= 0.5);
    assert_eq!(short_layout.status_rows, 1);
    assert!(!short_layout.status_elided);

    // Very long status text must stay 1 line, fixed height, same rects, and elide with '…'.
    doc.status = Some(StatusLine {
        text: "Running workspace integration tests across crates ".repeat(20),
    });
    doc.revision = 2;
    let long_frame = run_frame_with_events(&ctx, size, Vec::new(), &mut view, &doc, options);
    let long_layout = view.last_layout();
    assert_eq!(long_layout.scroll_rect, short_layout.scroll_rect);
    assert_eq!(long_layout.status_rect, short_layout.status_rect);
    assert_eq!(long_layout.status_rows, 1);
    assert!(
        long_layout.status_elided,
        "overlong status text must elide with ellipsis"
    );
    assert!(
        painted_elided_ellipsis(&long_frame.shapes),
        "elided status text must paint an ellipsis glyph"
    );

    // Embedded newlines must also stay one line and fixed height.
    doc.status = Some(StatusLine {
        text: "Line one\nLine two\nLine three".to_owned(),
    });
    doc.revision = 3;
    let _ = run_frame_with_events(&ctx, size, Vec::new(), &mut view, &doc, options);
    let multi_layout = view.last_layout();
    assert_eq!(multi_layout.scroll_rect, short_layout.scroll_rect);
    assert_eq!(multi_layout.status_rect, short_layout.status_rect);
    assert_eq!(multi_layout.status_rows, 1);
}

#[test]
fn tail_follow_scroll_stay_and_jump_to_live_button() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(104);
    let size = Vec2::new(900.0, 300.0);
    let options = ConversationViewOptions::default();

    let mut doc = ConversationDocument {
        has_conversation_form: true,
        blocks: (0..40)
            .map(|i| Block {
                id: BlockId::new(i),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&format!(
                    "Message number {i} with enough words to fill vertical space."
                ))])]),
            })
            .collect(),
        status: None,
        revision: 1,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };

    // Initial tail-follow: stays at bottom and hides Jump to live.
    let _ = run_frame_with_events(&ctx, size, Vec::new(), &mut view, &doc, options);
    let f2 = run_frame_with_events(&ctx, size, Vec::new(), &mut view, &doc, options);
    assert!(f2.output.is_at_bottom);
    assert!(view.is_following_tail());
    assert!(view.last_layout().jump_to_live_rect.is_none());
    let bottom_before_append = view.scroll_offset_y();

    // New output arrives while at bottom -> continues following the tail.
    doc.blocks.push(Block {
        id: BlockId::new(40),
        body: BlockBody::Agent(vec![Node::Paragraph(vec![plain("Live streaming block 40.")])]),
    });
    doc.revision = 2;
    let _ = run_frame_with_events(&ctx, size, Vec::new(), &mut view, &doc, options);
    let follow_frame = run_frame_with_events(&ctx, size, Vec::new(), &mut view, &doc, options);
    assert!(follow_frame.output.is_at_bottom);
    assert!(view.scroll_offset_y() > bottom_before_append);

    // Scroll up with real mouse-wheel events -> disengages tail-follow and shows "Jump to live".
    let scroll_center = view.last_layout().scroll_rect.center();
    let wheel_up = vec![
        Event::PointerMoved(scroll_center),
        Event::MouseWheel {
            source: MouseWheelSource::Unknown,
            unit: MouseWheelUnit::Point,
            delta: Vec2::new(0.0, 260.0),
            phase: TouchPhase::Move,
            modifiers: Modifiers::NONE,
        },
    ];
    let _ = run_frame_with_events(&ctx, size, wheel_up, &mut view, &doc, options);
    let mut scrolled_frame = run_frame_with_events(&ctx, size, Vec::new(), &mut view, &doc, options);
    for _ in 0..15 {
        let prev_y = view.scroll_offset_y();
        scrolled_frame = run_frame_with_events(&ctx, size, Vec::new(), &mut view, &doc, options);
        if (view.scroll_offset_y() - prev_y).abs() < 0.05 {
            break;
        }
    }
    assert!(!scrolled_frame.output.is_at_bottom);
    assert!(!view.is_following_tail());
    let scrolled_layout = view.last_layout();
    assert_eq!(scrolled_layout.jump_to_live_label, Some("Jump to live"));
    let jump_rect = scrolled_layout
        .jump_to_live_rect
        .expect("Jump to live button must be visible when scrolled up");
    assert!(
        painted_texts(&scrolled_frame.shapes)
            .iter()
            .any(|t| t == "Jump to live")
    );
    let offset_while_scrolled_up = view.scroll_offset_y();

    // New output arrives while scrolled up -> view stays put.
    doc.blocks.push(Block {
        id: BlockId::new(41),
        body: BlockBody::Agent(vec![Node::Paragraph(vec![plain("Live streaming block 41.")])]),
    });
    doc.revision = 3;
    let stay_frame = run_frame_with_events(&ctx, size, Vec::new(), &mut view, &doc, options);
    assert!(!stay_frame.output.is_at_bottom);
    assert!(
        (view.scroll_offset_y() - offset_while_scrolled_up).abs() <= 1.0,
        "expected scroll offset to stay at {offset_while_scrolled_up}, got {}",
        view.scroll_offset_y()
    );

    // Clicking "Jump to live" animates smoothly to the end within 220 ms and re-enables tail-follow.
    let _ = click_at(&ctx, size, jump_rect.center(), &mut view, &doc, options);
    let mut live_frame = run_frame_with_events(&ctx, size, Vec::new(), &mut view, &doc, options);
    for _ in 0..15 {
        if !view.is_scroll_animating() {
            break;
        }
        live_frame = run_frame_with_events(&ctx, size, Vec::new(), &mut view, &doc, options);
    }
    assert!(live_frame.output.is_at_bottom);
    assert!(view.is_following_tail());
    assert!(view.scroll_offset_y() > offset_while_scrolled_up + 50.0);
    assert!(view.last_layout().jump_to_live_rect.is_none());
}

#[test]
fn clicking_https_link_emits_action_and_non_https_link_does_not() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(105);
    let size = Vec2::new(1280.0, 900.0);
    let options = ConversationViewOptions::default();

    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![
                Node::Paragraph(vec![linked("Safe docs link", "https://example.com/pull/412")]),
                Node::Paragraph(vec![linked("Bad file link", "file:///etc/passwd")]),
                Node::Paragraph(vec![linked("Bad script link", "javascript:alert(1)")]),
                Node::Paragraph(vec![linked("Bad http link", "http://example.com/insecure")]),
            ]),
        }],
        status: None,
        revision: 1,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };

    // Rendering without a click emits no link action.
    let initial = run_frame_with_events(&ctx, size, Vec::new(), &mut view, &doc, options);
    assert!(initial.output.actions.is_empty());

    // Clicking the https link emits LinkClicked with the exact URL.
    let safe_rect = find_text_rect(&initial.shapes, "Safe docs link").expect("https link rect");
    let safe_click = click_at(&ctx, size, safe_rect.center(), &mut view, &doc, options);
    assert_eq!(
        safe_click.output.actions,
        vec![ConversationAction::LinkClicked(
            "https://example.com/pull/412".to_owned()
        )]
    );

    // Clicking non-https links emits no action.
    for needle in ["Bad file link", "Bad script link", "Bad http link"] {
        let bad_rect = find_text_rect(&initial.shapes, needle).expect("non-https link rect");
        let bad_click = click_at(&ctx, size, bad_rect.center(), &mut view, &doc, options);
        assert!(
            bad_click.output.actions.is_empty(),
            "non-https link '{needle}' must not emit an open-link action, got {:?}",
            bad_click.output.actions
        );
    }
}

#[test]
fn unvalidated_document_that_fails_validate_renders_without_panic() {
    let mut deep_node = Node::Paragraph(vec![plain("Deep unvalidated leaf")]);
    for depth in 0..(DocumentLimits::MAX_NESTING_DEPTH + 20) {
        deep_node = if depth % 2 == 0 {
            Node::Quote(vec![deep_node])
        } else {
            Node::List {
                ordered: true,
                start: 1,
                items: vec![ListItem {
                    task: None,
                    nodes: vec![deep_node],
                }],
            }
        };
    }

    let wide_cols: Vec<Vec<Inline>> = (0..600).map(|i| vec![plain(&format!("H{i}"))]).collect();
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![
            Block {
                id: BlockId::new(1),
                body: BlockBody::Agent(vec![
                    Node::Heading {
                        level: 0,
                        text: vec![plain("Invalid heading level 0")],
                    },
                    Node::Heading {
                        level: 99,
                        text: vec![plain("Invalid heading level 99")],
                    },
                    Node::Code {
                        language: Some("rust".to_owned()),
                        text: "\u{00f8} fn f() {}".to_owned(),
                        tokens: vec![
                            CodeToken {
                                range: std::ops::Range { start: 10, end: 2 }, // inverted
                                class: TokenClass::Keyword,
                            },
                            CodeToken {
                                range: 0..1, // splits 2-byte UTF-8 char
                                class: TokenClass::Function,
                            },
                            CodeToken {
                                range: 0..5000, // out of bounds
                                class: TokenClass::String,
                            },
                        ],
                    },
                    Node::Table {
                        head: wide_cols.clone(),
                        rows: vec![wide_cols],
                    },
                    deep_node,
                    Node::Embed(Embed {
                        kind: EmbedKind::Image,
                        asset: AssetRef::new(""),
                        width: u32::MAX,
                        height: u32::MAX,
                        fallback: String::new(),
                    }),
                ]),
            },
            Block {
                id: BlockId::new(2),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![linked(
                    "Invalid scheme",
                    "javascript:alert(1)",
                )])]),
            },
        ],
        status: Some(StatusLine {
            text: "x".repeat(DocumentLimits::MAX_TEXT_BYTES + 128),
        }),
        revision: 1,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };

    assert!(
        doc.validate().is_err(),
        "test document must intentionally fail ConversationDocument::validate()"
    );

    for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(resolved);
        let ctx = test_ctx();
        let mut view = ConversationView::new(106);
        let out = run_frame(
            &ctx,
            Vec2::new(1280.0, 900.0),
            &mut view,
            &doc,
            ConversationViewOptions::default(),
        );
        assert!(out.visible_block_count > 0);
        assert!(out.actions.is_empty());
    }
}

struct RecordingEmbedPainter {
    seen: Vec<(BlockId, String, EmbedKind)>,
}

impl EmbedPainter for RecordingEmbedPainter {
    fn paint_embed(
        &mut self,
        ui: &mut egui::Ui,
        block_id: BlockId,
        embed: &Embed,
        max_width: f32,
        _metrics: &ConversationMetrics,
    ) -> Option<ConversationAction> {
        self.seen
            .push((block_id, embed.asset.as_str().to_owned(), embed.kind.clone()));
        let _ = ui.allocate_exact_size(Vec2::new(max_width, 40.0), egui::Sense::hover());
        None
    }
}

#[test]
fn plain_text_is_never_markup_and_embeds_delegate_to_embed_painter() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(107);
    let size = Vec2::new(1280.0, 900.0);
    let options = ConversationViewOptions::default();

    let raw_markup = "# Not a heading **not bold** [fake](https://example.com) <script>alert(1)</script>";
    let mut builder = ConversationDocumentBuilder::new(1).has_conversation_form(true);
    builder
        .push_block(Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![
                Node::Paragraph(vec![plain(raw_markup)]),
                Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: AssetRef::new("diagram.png"),
                    width: 640,
                    height: 360,
                    fallback: "Diagram".to_owned(),
                }),
            ]),
        })
        .expect("valid block");
    let doc = builder.build();

    let mut painter = RecordingEmbedPainter { seen: Vec::new() };
    let mut output = ConversationViewOutput::default();
    let full = ctx
        .run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    output = view.show_with_embed_painter(ui, &doc, options, &mut painter);
                });
            },
        )
        .discard_textures();

    assert_eq!(painter.seen.len(), 1);
    assert_eq!(painter.seen[0].0, BlockId::new(1));
    assert_eq!(painter.seen[0].1, "diagram.png");
    assert_eq!(painter.seen[0].2, EmbedKind::Image);
    assert!(output.actions.is_empty());

    // Raw markup stays literal text and clicking it emits no link action.
    let markup_rect = find_text_rect(&full.shapes, "<script>alert(1)</script>").expect("raw markup painted");
    let click_res = click_at(&ctx, size, markup_rect.center(), &mut view, &doc, options);
    assert!(click_res.output.actions.is_empty());
}

#[test]
fn unlabeled_code_block_omits_text_header_and_paints_sgr_tokens() {
    use horizon_conversation::{CodeToken, TokenClass};

    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let code = "for x in items:\n    print(\"ok\")";
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![Node::Code {
                language: None,
                text: code.to_owned(),
                tokens: vec![
                    CodeToken {
                        range: 0..3,
                        class: TokenClass::Keyword,
                    },
                    CodeToken {
                        range: 20..25,
                        class: TokenClass::Function,
                    },
                ],
            }]),
        }],
        status: None,
        revision: 1,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };
    let mut view = ConversationView::new(73);
    let output = ctx
        .run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 320.0))),
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = view.show(ui, &doc, ConversationViewOptions::default());
                });
            },
        )
        .discard_textures();
    assert!(
        find_text_rect(&output.shapes, "TEXT").is_none(),
        "unlabeled code block must not paint a loud TEXT header"
    );
    assert!(
        find_text_rect(&output.shapes, "Copy").is_some(),
        "unlabeled code block must still paint Copy button"
    );
    assert!(
        find_text_rect(&output.shapes, "for x in items:").is_some(),
        "unlabeled code block must paint code body"
    );
}

#[test]
fn code_block_fits_80_character_line_without_horizontal_scroll_in_40_em_column() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let line80 = "// 01234567890123456789012345678901234567890123456789012345678901234567890123456";
    assert_eq!(line80.len(), 80);
    let code = format!("fn check() {{\n{line80}\n}}");
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![Node::Code {
                language: Some("rust".to_owned()),
                text: code,
                tokens: Vec::new(),
            }]),
        }],
        status: None,
        revision: 1,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };

    fn find_code_galley_and_clip(shapes: &[ClippedShape], needle: &str) -> Option<(f32, f32)> {
        fn visit(shape: &Shape, needle: &str) -> Option<f32> {
            match shape {
                Shape::Text(text) if text.galley.text().contains(needle) => Some(text.galley.size().x),
                Shape::Vec(children) => children.iter().find_map(|child| visit(child, needle)),
                _ => None,
            }
        }
        shapes
            .iter()
            .find_map(|clipped| visit(&clipped.shape, needle).map(|w| (w, clipped.clip_rect.width())))
    }

    let mut failures = Vec::new();
    for width in [645.0_f32, 688.0, 731.0, 774.0, 936.0] {
        let ctx = test_ctx();
        let mut view = ConversationView::new(108);
        let full = ctx
            .run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 400.0))),
                    ..RawInput::default()
                },
                |ui| {
                    egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                        let _ = view.show(ui, &doc, ConversationViewOptions::default());
                    });
                },
            )
            .discard_textures();
        let (galley_w, clip_w) =
            find_code_galley_and_clip(&full.shapes, line80).expect("painted 80-character code line");
        if galley_w > clip_w + 0.5 {
            failures.push(format!(
                "width={width}: galley_w={galley_w:.3} > clip_w={clip_w:.3} + 0.5"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "80-character code line overflowed code block inner rect:\n{}",
        failures.join("\n")
    );
}
