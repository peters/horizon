use std::sync::Arc;
use std::time::Instant;

use egui::{Context, Pos2, RawInput, Rect, Vec2};
use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockId, CodeToken, ConversationDocument, ConversationDocumentBuilder, DocumentLimits,
    Embed, EmbedKind, Inline, InlineStyle, ListItem, Node, Question, QuestionOption, StatusLine, TokenClass, ToolCall,
};

use crate::app::bootstrap::configure_fonts;
use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::ResolvedTheme;

use super::style::ConversationMetrics;
use super::virtual_list::VirtualListState;
use super::{ConversationView, ConversationViewOptions, ConversationViewOutput};
use horizon_conversation::links::is_allowed_link_target;

pub(super) fn plain(text: &str) -> Inline {
    Inline {
        text: text.to_owned(),
        style: InlineStyle::NONE,
        link: None,
    }
}

fn styled(text: &str, style: InlineStyle) -> Inline {
    Inline {
        text: text.to_owned(),
        style,
        link: None,
    }
}

pub(super) fn linked(text: &str, url: &str) -> Inline {
    Inline {
        text: text.to_owned(),
        style: InlineStyle::NONE,
        link: Some(url.to_owned()),
    }
}

pub(super) fn test_ctx() -> Context {
    let ctx = Context::default();
    ctx.set_fonts(configure_fonts());
    ctx
}

pub(crate) fn metrics_for_test(factor: f32, resolved_theme: ResolvedTheme) -> ConversationMetrics {
    ConversationMetrics::for_view(1280.0, factor, resolved_theme)
}

pub(super) fn run_frame(
    ctx: &Context,
    size: Vec2,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    options: ConversationViewOptions,
) -> ConversationViewOutput {
    let _default_theme = crate::test_egui::theme_override()
        .is_none()
        .then(|| with_theme(ResolvedTheme::Dark));
    let mut output = ConversationViewOutput::default();
    let _ = ctx
        .run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    output = view.show(ui, doc, options);
                });
            },
        )
        .discard_textures();
    output
}

fn showcase_agent_nodes() -> Vec<Node> {
    let rust_code = "// Offset per row\npub fn local_rows(n: usize) -> usize {\n    n + 1\n}";
    let mut nodes: Vec<Node> = (1..=6)
        .map(|level| Node::Heading {
            level,
            text: vec![plain(&format!("Heading {level}"))],
        })
        .collect();
    nodes.extend([
        Node::Paragraph(vec![
            plain("Prose with "),
            styled("bold", InlineStyle::BOLD),
            plain(", "),
            styled("italic", InlineStyle::ITALIC),
            plain(", "),
            styled("struck", InlineStyle::STRIKETHROUGH),
            plain(", "),
            styled("inline_code", InlineStyle::CODE),
            plain(", "),
            linked("safe link", "https://example.com/pull/412"),
            plain(" and "),
            linked("docs link", "https://example.com/docs"),
            plain("."),
        ]),
        Node::List {
            ordered: false,
            start: 1,
            items: vec![
                ListItem {
                    task: None,
                    nodes: vec![
                        Node::Paragraph(vec![plain("First bullet")]),
                        Node::List {
                            ordered: true,
                            start: 1,
                            items: vec![ListItem {
                                task: None,
                                nodes: vec![Node::Paragraph(vec![plain("Nested ordered item")])],
                            }],
                        },
                    ],
                },
                ListItem {
                    task: Some(true),
                    nodes: vec![Node::Paragraph(vec![plain("Done task")])],
                },
                ListItem {
                    task: Some(false),
                    nodes: vec![Node::Paragraph(vec![plain("Pending task")])],
                },
            ],
        },
        Node::Quote(vec![Node::Paragraph(vec![plain(
            "Heights are in centimetres above chart datum.",
        )])]),
        Node::Code {
            language: Some("rust".to_owned()),
            text: rust_code.to_owned(),
            tokens: vec![
                CodeToken {
                    range: 0..17,
                    class: TokenClass::Comment,
                },
                CodeToken {
                    range: 18..24,
                    class: TokenClass::Keyword,
                },
                CodeToken {
                    range: 25..35,
                    class: TokenClass::Function,
                },
            ],
        },
        Node::Table {
            head: vec![vec![plain("Tide")], vec![plain("Before")], vec![plain("After")]],
            rows: vec![
                vec![vec![plain("High")], vec![plain("05:42")], vec![plain("04:42")]],
                vec![vec![plain("Low")], vec![plain("11:58")], vec![plain("10:58")]],
            ],
        },
        Node::Embed(Embed {
            kind: EmbedKind::Image,
            asset: AssetRef::new("tide-table-oslo.png"),
            width: 1280,
            height: 560,
            fallback: "The rendered table after the fix".to_owned(),
        }),
        Node::Embed(Embed {
            kind: EmbedKind::Other("pdf".to_owned()),
            asset: AssetRef::new("report.pdf"),
            width: 0,
            height: 0,
            fallback: "report.pdf".to_owned(),
        }),
    ]);
    nodes
}

fn full_showcase_document() -> ConversationDocument {
    let mut builder = ConversationDocumentBuilder::new(1)
        .has_conversation_form(true)
        .status(StatusLine {
            text: "Running workspace tests... 42s".to_owned(),
        })
        .expect("valid status");

    builder
        .push_block(Block {
            id: BlockId::new(10),
            body: BlockBody::Person(vec![Node::Paragraph(vec![
                plain("The tide table for Oslo is one hour off after 25 October. Check "),
                styled("table.rs", InlineStyle::CODE),
                plain("."),
            ])]),
        })
        .expect("person block");

    builder
        .push_block(Block {
            id: BlockId::new(20),
            body: BlockBody::ToolRun(vec![
                ToolCall {
                    name: "Read".to_owned(),
                    argument: "crates/tide-core/src/table.rs".to_owned(),
                    preview: vec!["Read 212 lines".to_owned()],
                },
                ToolCall {
                    name: "Bash".to_owned(),
                    argument: "cargo test -p tide-core dst".to_owned(),
                    preview: vec!["test result: ok. 3 passed; 0 failed".to_owned()],
                },
            ]),
        })
        .expect("tool run");

    builder
        .push_block(Block {
            id: BlockId::new(30),
            body: BlockBody::Agent(showcase_agent_nodes()),
        })
        .expect("agent block");

    builder
        .push_block(Block {
            id: BlockId::new(40),
            body: BlockBody::Question(Question {
                title: "Which harbours should the picker show first?".to_owned(),
                prompt: Some("Choose the default ordering.".to_owned()),
                options: vec![
                    QuestionOption {
                        label: "Nearest to the visitor".to_owned(),
                        description: Some("Uses the harbour coordinates".to_owned()),
                        selected: true,
                    },
                    QuestionOption {
                        label: "Alphabetical".to_owned(),
                        description: None,
                        selected: false,
                    },
                ],
                multi_select: false,
                tabs: Vec::new(),
                active_tab: None,
                review: Vec::new(),
                allow_free_text: false,
            }),
        })
        .expect("question block");

    builder.build()
}

#[test]
fn all_block_kinds_render_without_panic_in_dark_and_light() {
    let doc = full_showcase_document();
    for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(resolved);
        let ctx = test_ctx();
        let mut view = ConversationView::new(1);
        for expand in [false, true] {
            let options = ConversationViewOptions {
                expand_tool_runs_by_default: expand,
                ..ConversationViewOptions::default()
            };
            let out = run_frame(&ctx, Vec2::new(1280.0, 900.0), &mut view, &doc, options);
            assert!(out.visible_block_count > 0);
            assert!(out.total_height > 0.0);
        }
    }
}

#[test]
fn streaming_update_only_relayouts_changed_tail_block() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(2);
    let options = ConversationViewOptions::default();

    let mut doc = ConversationDocument {
        has_conversation_form: true,
        blocks: (0..6)
            .map(|i| Block {
                id: BlockId::new(i * 10),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&format!("Stable block {i}"))])]),
            })
            .collect(),
        status: None,
        revision: 1,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };

    // Warm up two frames so scroll and heights settle.
    let _ = run_frame(&ctx, Vec2::new(1000.0, 800.0), &mut view, &doc, options);
    let _ = run_frame(&ctx, Vec2::new(1000.0, 800.0), &mut view, &doc, options);

    // Unchanged frame must incur zero cache misses.
    view.reset_layout_stats();
    let _ = run_frame(&ctx, Vec2::new(1000.0, 800.0), &mut view, &doc, options);
    let idle_stats = view.layout_stats();
    assert_eq!(idle_stats.misses, 0, "unchanged frame must reuse cached layouts");
    assert_eq!(idle_stats.hits, 6);

    // Mutate only the last block and bump revision.
    if let Some(last) = doc.blocks.last_mut() {
        last.body = BlockBody::Agent(vec![Node::Paragraph(vec![plain("Streaming tail token 1 2 3")])]);
    }
    doc.revision = 2;

    view.reset_layout_stats();
    let _ = run_frame(&ctx, Vec2::new(1000.0, 800.0), &mut view, &doc, options);
    let stream_stats = view.layout_stats();
    assert_eq!(
        stream_stats.misses, 1,
        "streaming tail update must re-layout only the last block"
    );
    assert_eq!(
        stream_stats.hits, 5,
        "all earlier visible blocks must hit the layout cache"
    );
}

#[test]
fn layout_cache_enforces_capacity_bound_with_eviction() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::with_cache_capacity(3, 4);
    let options = ConversationViewOptions::default();

    let blocks: Vec<Block> = (0..12)
        .map(|i| Block {
            id: BlockId::new(i),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&format!("Line {i}"))])]),
        })
        .collect();
    let doc = ConversationDocument::from_parts(true, blocks.clone(), None, 1, Vec::new());
    let out1 = run_frame(&ctx, Vec2::new(900.0, 900.0), &mut view, &doc, options);
    assert_eq!(view.cached_block_count(), out1.visible_block_count);
    assert_eq!(view.layout_stats().evictions, 0);

    let small_doc = ConversationDocument::from_parts(true, blocks[..2].to_vec(), None, 2, Vec::new());
    let _ = run_frame(&ctx, Vec2::new(900.0, 900.0), &mut view, &small_doc, options);
    assert!(view.cached_block_count() <= 4);
    assert!(view.layout_stats().evictions > 0);
}

#[test]
fn tail_follow_tracks_scroll_and_jump_to_latest() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(4);
    let options = ConversationViewOptions::default();

    let mut doc = ConversationDocument {
        has_conversation_form: true,
        blocks: (0..40)
            .map(|i| Block {
                id: BlockId::new(i),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&format!(
                    "Message number {i} with enough words to occupy vertical height."
                ))])]),
            })
            .collect(),
        status: None,
        revision: 1,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };

    // Starts following the tail.
    let out1 = run_frame(&ctx, Vec2::new(900.0, 300.0), &mut view, &doc, options);
    assert!(out1.is_at_bottom);
    assert!(view.is_following_tail());

    // Scroll up to the top -> disengages tail-follow.
    view.set_scroll_offset_y(0.0);
    let out2 = run_frame(&ctx, Vec2::new(900.0, 300.0), &mut view, &doc, options);
    assert!(!out2.is_at_bottom);
    assert!(!view.is_following_tail());

    // New block arrives while scrolled up -> stays at top, does not jump to bottom.
    doc.blocks.push(Block {
        id: BlockId::new(40),
        body: BlockBody::Agent(vec![Node::Paragraph(vec![plain("New trailing message")])]),
    });
    doc.revision = 2;
    let out3 = run_frame(&ctx, Vec2::new(900.0, 300.0), &mut view, &doc, options);
    assert!(!out3.is_at_bottom);
    assert!(view.scroll_offset_y() < 10.0);

    // Jump to latest re-engages tail-follow and moves to the bottom.
    view.jump_to_latest();
    let out4 = run_frame(&ctx, Vec2::new(900.0, 300.0), &mut view, &doc, options);
    assert!(out4.is_at_bottom);
    assert!(view.scroll_offset_y() > 100.0);
}

#[test]
fn scroll_position_compensates_when_block_above_viewport_grows() {
    let metrics = metrics_for_test(1.0, ResolvedTheme::Dark);
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: (0..10)
            .map(|i| Block {
                id: BlockId::new(i),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&format!("Block {i}"))])]),
            })
            .collect(),
        status: None,
        revision: 1,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };

    let mut list = VirtualListState::default();
    let inputs = super::block_layout_cache_key(BlockId(0), 0, 720.0, 1.0, false, true, &metrics).inputs;
    list.sync_document(&doc, inputs, false, &metrics);
    let old_h = list.slots()[0].height;
    let delta = list.record_measured_height(0, old_h + 60.0, 200.0);
    assert!((delta - 60.0).abs() < 0.01);
}

#[test]
fn virtualized_4096_block_document_paints_fast_after_warmup() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(5);
    let options = ConversationViewOptions::default();

    let mut builder = ConversationDocumentBuilder::new(1).has_conversation_form(true);
    for i in 0..DocumentLimits::MAX_BLOCKS {
        let id = u64::try_from(i).expect("usize fits u64");
        builder
            .push_block(Block {
                id: BlockId::new(id),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&format!(
                    "Block {i}: synthetic conversation turn for virtualization check."
                ))])]),
            })
            .expect("within block limit");
    }
    let doc = builder.build();

    // Warm up.
    let warm = run_frame(&ctx, Vec2::new(1280.0, 720.0), &mut view, &doc, options);
    assert!(
        warm.visible_block_count < 64,
        "virtual list must paint only visible blocks, got {}",
        warm.visible_block_count
    );
    let _ = run_frame(&ctx, Vec2::new(1280.0, 720.0), &mut view, &doc, options);

    // Measure 20 steady-state frames.
    view.reset_layout_stats();
    let start = Instant::now();
    for _ in 0..20 {
        let out = run_frame(&ctx, Vec2::new(1280.0, 720.0), &mut view, &doc, options);
        assert!(out.visible_block_count < 64);
    }
    let avg_ms = start.elapsed().as_secs_f64() * 1000.0 / 20.0;
    assert_eq!(view.layout_stats().misses, 0, "steady-state frames must hit cache");

    // In release/profiling builds this must be well under 4 ms; in opt-level=1 test
    // builds keep a safe upper bound so slow CI VMs never flake.
    let limit_ms = if cfg!(debug_assertions) { 50.0 } else { 4.0 };
    assert!(
        avg_ms < limit_ms,
        "4,096-block frame average {avg_ms:.3} ms exceeded {limit_ms:.1} ms"
    );
}

#[test]
fn link_filter_accepts_only_clean_https_urls() {
    assert!(is_allowed_link_target("https://example.com/pull/412"));
    assert!(is_allowed_link_target("HTTPS://api.example.com/v1/tides?harbour=oslo"));
    assert!(!is_allowed_link_target("http://example.com"));
    assert!(!is_allowed_link_target("file:///etc/passwd"));
    assert!(!is_allowed_link_target("javascript:alert(1)"));
    assert!(!is_allowed_link_target("data:text/html,hi"));
    assert!(!is_allowed_link_target("https://"));
    assert!(!is_allowed_link_target("https:///empty-host"));
    assert!(!is_allowed_link_target("https://example.com/\nfoo"));
    assert!(!is_allowed_link_target("https://example.com/\u{0085}x"));
    assert!(!is_allowed_link_target("https://example.com/\u{202E}x"));
    assert!(!is_allowed_link_target("https://example.com/\u{200B}x"));
    assert!(!is_allowed_link_target("https://example.com/\u{FEFF}x"));
    assert!(!is_allowed_link_target("https://example.com/a b"));
    assert!(!is_allowed_link_target(" https://example.com"));
}

#[test]
fn malicious_and_adversarial_content_renders_without_panic() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(6);
    let options = ConversationViewOptions::default();

    // 1. Very long unbroken word.
    let long_word = "w".repeat(10_000);

    // 2. Wide 500-column table (unvalidated stress case) and 64-column validated table.
    let wide_head: Vec<Vec<Inline>> = (0..500).map(|i| vec![plain(&format!("C{i}"))]).collect();
    let wide_row: Vec<Vec<Inline>> = (0..500).map(|i| vec![plain(&format!("V{i}"))]).collect();

    // 3. Deep nesting at MAX_NESTING_DEPTH.
    let mut nested = Node::Paragraph(vec![plain("Deep leaf")]);
    for depth in 0..DocumentLimits::MAX_NESTING_DEPTH {
        if depth % 2 == 0 {
            nested = Node::Quote(vec![nested]);
        } else {
            nested = Node::List {
                ordered: false,
                start: 1,
                items: vec![ListItem {
                    task: None,
                    nodes: vec![nested],
                }],
            };
        }
    }

    // 4. RTL, combining characters, and emoji.
    let unicode_text = "مرحبا بالعالم שלום עולם e\u{0301}\u{0308}\u{0327} 🦀🌊👨‍👩‍👧‍👦";

    // 5. Malformed code token ranges (out of bounds & mid-UTF-8).
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![
            Block {
                id: BlockId::new(1),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&long_word)])]),
            },
            Block {
                id: BlockId::new(2),
                body: BlockBody::Agent(vec![Node::Table {
                    head: wide_head,
                    rows: vec![wide_row],
                }]),
            },
            Block {
                id: BlockId::new(3),
                body: BlockBody::Agent(vec![nested]),
            },
            Block {
                id: BlockId::new(4),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(unicode_text)])]),
            },
            Block {
                id: BlockId::new(5),
                body: BlockBody::Agent(vec![Node::Code {
                    language: Some("rust".to_owned()),
                    text: "\u{e9} let x = 1;".to_owned(),
                    tokens: vec![
                        CodeToken {
                            range: 0..1, // mid-char boundary
                            class: TokenClass::Keyword,
                        },
                        CodeToken {
                            range: 0..999, // out of bounds
                            class: TokenClass::String,
                        },
                    ],
                }]),
            },
        ],
        status: None,
        revision: 1,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    };

    let out = run_frame(&ctx, Vec2::new(900.0, 800.0), &mut view, &doc, options);
    assert!(out.visible_block_count > 0);
}

#[test]
fn zoom_levels_from_50_to_200_percent_rekey_cache_cleanly() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(7);
    let doc = full_showcase_document();

    for zoom in [0.5, 1.0, 1.5, 2.0] {
        let options = ConversationViewOptions {
            zoom,
            ..ConversationViewOptions::default()
        };
        let out = run_frame(&ctx, Vec2::new(1920.0, 1080.0), &mut view, &doc, options);
        assert!(out.visible_block_count > 0);
    }
}

fn framed_block_samples() -> Vec<(&'static str, Block)> {
    vec![
        (
            "code",
            Block {
                id: BlockId::new(1),
                body: BlockBody::Agent(vec![Node::Code {
                    language: Some("rust".to_owned()),
                    text: "let x = 1;".to_owned(),
                    tokens: Vec::new(),
                }]),
            },
        ),
        (
            "table",
            Block {
                id: BlockId::new(2),
                body: BlockBody::Agent(vec![Node::Table {
                    head: vec![vec![plain("A")], vec![plain("B")]],
                    rows: vec![vec![vec![plain("1")], vec![plain("2")]]],
                }]),
            },
        ),
        (
            "image_embed",
            Block {
                id: BlockId::new(3),
                body: BlockBody::Agent(vec![Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: AssetRef::new("chart.png"),
                    width: 640,
                    height: 320,
                    fallback: "Chart".to_owned(),
                })]),
            },
        ),
        (
            "other_embed",
            Block {
                id: BlockId::new(4),
                body: BlockBody::Agent(vec![Node::Embed(Embed {
                    kind: EmbedKind::Other("audio".to_owned()),
                    asset: AssetRef::new("clip.ogg"),
                    width: 0,
                    height: 0,
                    fallback: "Audio clip".to_owned(),
                })]),
            },
        ),
        (
            "question",
            Block {
                id: BlockId::new(5),
                body: BlockBody::Question(Question {
                    title: "Pick one".to_owned(),
                    prompt: Some("Choose an order.".to_owned()),
                    options: vec![QuestionOption {
                        label: "First".to_owned(),
                        description: None,
                        selected: true,
                    }],
                    multi_select: false,
                    tabs: Vec::new(),
                    active_tab: None,
                    review: Vec::new(),
                    allow_free_text: false,
                }),
            },
        ),
        (
            "expanded_tool_run",
            Block {
                id: BlockId::new(6),
                body: BlockBody::ToolRun(vec![ToolCall {
                    name: "Read".to_owned(),
                    argument: "src/main.rs".to_owned(),
                    preview: vec!["Read 40 lines".to_owned()],
                }]),
            },
        ),
    ]
}

#[test]
fn all_framed_blocks_match_column_width_exactly() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let metrics = ConversationMetrics::for_view(1280.0, 1.0, ResolvedTheme::Dark);
    let column_width = metrics.column_width;

    for (label, block) in framed_block_samples() {
        let mut measured_w = 0.0_f32;
        let _ = ctx
            .run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 900.0))),
                    ..RawInput::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let mut pool = super::inline::GalleyPool::miss();
                        let mut embed_painter = super::PlaceholderEmbedPainter;
                        let mut actions = Vec::new();
                        let resp = ui.vertical(|ui| {
                            ui.set_width(column_width);
                            let mut render_ctx = super::blocks::BlockRenderCtx {
                                block_id: block.id,
                                column_width,
                                metrics: &metrics,
                                tool_expanded: true,
                                lane_rows: true,
                                pool: &mut pool,
                                embed_painter: &mut embed_painter,
                                actions: &mut actions,
                            };
                            super::blocks::render_block(ui, &block, &mut render_ctx);
                        });
                        measured_w = resp.response.rect.width();
                    });
                },
            )
            .discard_textures();
        assert!(
            (measured_w - column_width).abs() <= 0.5,
            "block '{label}' rendered at width {measured_w}, expected {column_width}"
        );
    }
}

#[test]
fn drag_selection_and_copy_work_in_prose_and_code() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(42);
    let options = ConversationViewOptions::default();

    let mut builder = ConversationDocumentBuilder::new(1).has_conversation_form(true);
    builder
        .push_block(Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![
                Node::Paragraph(vec![plain("Alpha beta gamma delta epsilon zeta eta theta iota kappa.")]),
                Node::Code {
                    language: Some("rust".to_owned()),
                    text: "pub fn harbor_offset() -> i32 { 42 }".to_owned(),
                    tokens: Vec::new(),
                },
            ]),
        })
        .expect("block within limits");
    let doc = builder.build();

    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 900.0));
    let mut run_events = |events: Vec<egui::Event>| -> (Vec<String>, Option<Rect>) {
        let mut full = ctx.run_ui(
            RawInput {
                screen_rect: Some(screen),
                events,
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = view.show(ui, &doc, options);
                });
            },
        );
        full.textures_delta.clear();
        let copied = full
            .platform_output
            .commands
            .into_iter()
            .filter_map(|cmd| match cmd {
                egui::OutputCommand::CopyText(text) => Some(text),
                _ => None,
            })
            .collect();
        (copied, view.last_layout().column_rect)
    };

    // Initial layout frame: read column geometry and metrics from the rendered view.
    let (_, initial_col) = run_events(Vec::new());
    let metrics = ConversationMetrics::for_view(screen.width(), options.zoom, ResolvedTheme::Dark);
    let col = initial_col.expect("rendered column rect");

    let mut drag_and_copy = |start_x: f32, end_x: f32, y: f32| -> Vec<String> {
        let _ = run_events(vec![
            egui::Event::PointerMoved(Pos2::new(start_x, y)),
            egui::Event::PointerButton {
                pos: Pos2::new(start_x, y),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        let _ = run_events(vec![egui::Event::PointerMoved(Pos2::new(end_x, y))]);
        let _ = run_events(vec![egui::Event::PointerButton {
            pos: Pos2::new(end_x, y),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        run_events(vec![egui::Event::Copy]).0
    };

    // 1. Drag across prose paragraph and copy.
    let prose_y = col.min.y + metrics.body_line_height * 0.5;
    let copied_prose = drag_and_copy(
        col.min.x + 6.0 * metrics.zoom,
        col.min.x + 160.0 * metrics.zoom,
        prose_y,
    );
    assert!(
        copied_prose
            .iter()
            .any(|text| text.contains("Alpha") || text.contains("beta")),
        "expected drag-selected prose to copy, got {copied_prose:?}"
    );

    // 2. Drag across code block body and copy.
    let code_y = col.min.y
        + metrics.body_line_height
        + metrics.node_gap
        + metrics.code_header_height
        + 10.0 * metrics.zoom
        + metrics.code_line_height * 0.5;
    let copied_code = drag_and_copy(
        col.min.x + 14.0 * metrics.zoom,
        col.min.x + 200.0 * metrics.zoom,
        code_y,
    );
    assert!(
        copied_code
            .iter()
            .any(|text| text.contains("pub fn") || text.contains("harbor_offset")),
        "expected drag-selected code to copy, got {copied_code:?}"
    );
}

pub(super) fn find_painted_galley(shapes: &[egui::epaint::ClippedShape], needle: &str) -> Option<Arc<egui::Galley>> {
    fn visit(shape: &egui::Shape, needle: &str) -> Option<std::sync::Arc<egui::Galley>> {
        match shape {
            egui::Shape::Text(text) if text.galley.job.text.contains(needle) => {
                Some(std::sync::Arc::clone(&text.galley))
            }
            egui::Shape::Vec(children) => children.iter().find_map(|child| visit(child, needle)),
            _ => None,
        }
    }
    shapes.iter().find_map(|clipped| visit(&clipped.shape, needle))
}

#[test]
fn conversation_view_invalidates_layout_cache_after_live_theme_switch() {
    let ctx = test_ctx();
    ctx.set_theme(egui::Theme::Dark);
    let doc = ConversationDocument::from_parts(
        true,
        vec![Block {
            id: BlockId(1),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(
                "Updated endpoints and verified tests pass.",
            )])]),
        }],
        None,
        1,
        Vec::new(),
    );
    let mut view = ConversationView::new(71);
    let size = Vec2::new(800.0, 400.0);
    let options = ConversationViewOptions::default();

    let run_capture = |view: &mut ConversationView, theme: ResolvedTheme, switch_to_light: bool| {
        let _guard = with_theme(theme);
        let output = ctx
            .run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    ..RawInput::default()
                },
                |ui| {
                    if switch_to_light {
                        ui.ctx().set_theme(egui::Theme::Light);
                    }
                    egui::CentralPanel::default().show(ui, |ui| {
                        let _ = view.show(ui, &doc, options);
                    });
                },
            )
            .discard_textures();
        find_painted_galley(&output.shapes, "Updated endpoints").expect("painted galley")
    };

    // Frame 1: dark theme steady state populates the cache.
    let _dark = run_capture(&mut view, ResolvedTheme::Dark, false);
    assert_eq!(view.layout_stats().misses, 1);
    assert_eq!(view.layout_stats().hits, 0);

    // Frame 2: transition frame where the theme switches to Light mid-pass (as
    // in HorizonApp::prepare_frame) while epaint still renders against the dark
    // font atlas until the next begin_pass.
    let transition_galley = run_capture(&mut view, ResolvedTheme::Light, true);
    assert_eq!(view.layout_stats().misses, 2);
    assert_eq!(view.layout_stats().hits, 0);

    // Frame 3: begin_pass sees Light TextOptions, rebuilds GlyphAtlas, and
    // clears epaint's GalleyCache. ConversationView must miss and re-shape a
    // new Arc<Galley> instead of reusing the stale transition-frame galley.
    let light_after_reset = run_capture(&mut view, ResolvedTheme::Light, false);
    assert_eq!(view.layout_stats().misses, 3);
    assert_eq!(view.layout_stats().hits, 0);
    assert!(
        !std::sync::Arc::ptr_eq(&transition_galley, &light_after_reset),
        "cache must not reuse a galley shaped before the font atlas reset"
    );

    // Frame 4: steady state in Light theme hits the cache and reuses the fresh galley.
    let light_steady = run_capture(&mut view, ResolvedTheme::Light, false);
    assert_eq!(view.layout_stats().misses, 3);
    assert_eq!(view.layout_stats().hits, 1);
    assert!(std::sync::Arc::ptr_eq(&light_after_reset, &light_steady));
}

#[test]
fn conversation_view_invalidates_layout_cache_after_set_fonts() {
    let ctx = test_ctx();
    let runs = vec![plain("Atlas reset "), styled("set_fonts", InlineStyle::ITALIC)];
    let doc = ConversationDocument::from_parts(
        true,
        vec![Block {
            id: BlockId(1),
            body: BlockBody::Agent(vec![Node::Paragraph(runs)]),
        }],
        None,
        1,
        Vec::new(),
    );
    let mut view = ConversationView::new(72);
    let size = Vec2::new(800.0, 400.0);
    let options = ConversationViewOptions::default();

    let run_capture = |view: &mut ConversationView| {
        let output = ctx
            .run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    ..RawInput::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let _ = view.show(ui, &doc, options);
                    });
                },
            )
            .discard_textures();
        find_painted_galley(&output.shapes, "Atlas reset").expect("painted galley")
    };

    let before = run_capture(&mut view);
    assert_eq!(view.layout_stats().misses, 1);
    assert_eq!(view.layout_stats().hits, 0);
    let before_em = &before.job.sections[1].format;
    assert!(before_em.font_id.family == crate::typeface::italic_family() && !before_em.italics);

    ctx.set_fonts(egui::FontDefinitions::default());

    let after = run_capture(&mut view);
    assert_eq!(view.layout_stats().misses, 2);
    assert_eq!(view.layout_stats().hits, 0);
    let after_em = &after.job.sections[1].format;
    assert!(after_em.font_id.family == egui::FontFamily::Proportional && after_em.italics);
    assert!(
        !std::sync::Arc::ptr_eq(&before, &after),
        "set_fonts rebuilds the font atlas and must invalidate cached galleys"
    );

    let steady = run_capture(&mut view);
    assert_eq!(view.layout_stats().misses, 2);
    assert_eq!(view.layout_stats().hits, 1);
    assert!(std::sync::Arc::ptr_eq(&after, &steady));
}

#[test]
fn divider_blocks_render_cleanly_in_dark_and_light() {
    let mut builder = ConversationDocumentBuilder::new(1);
    builder
        .push_block(Block {
            id: BlockId::new(1),
            body: BlockBody::Divider("Conversation cleared".to_owned()),
        })
        .expect("cleared divider");
    builder
        .push_block(Block {
            id: BlockId::new(2),
            body: BlockBody::Divider("Conversation compacted".to_owned()),
        })
        .expect("compacted divider");
    let doc = builder.build();

    for resolved_theme in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _theme = with_theme(resolved_theme);
        let ctx = test_ctx();
        let mut view = ConversationView::new(901);
        let options = ConversationViewOptions {
            zoom: 1.0,
            ..ConversationViewOptions::default()
        };
        let _ = run_frame(&ctx, Vec2::new(720.0, 400.0), &mut view, &doc, options);
        assert!(view.layout_stats().misses >= 2);
    }
}
