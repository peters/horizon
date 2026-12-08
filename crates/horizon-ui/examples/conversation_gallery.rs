#![forbid(unsafe_code)]

//! Interactive gallery and benchmark harness for Horizon's conversation renderer.
//!
//! Run interactively:
//! `cargo run -p horizon-ui --example conversation_gallery`
//!
//! Run headless 4,096-block release benchmark:
//! `cargo run --release -p horizon-ui --example conversation_gallery -- --bench-4096`

#[path = "../src/conversation_view/mod.rs"]
#[allow(dead_code)]
mod conversation_view;
#[path = "../src/theme.rs"]
#[allow(dead_code)]
mod theme;
#[path = "../src/typeface.rs"]
#[allow(dead_code)]
mod typeface;

use std::time::Instant;

use egui::{Align, Context, FontData, FontDefinitions, FontFamily, Layout, Pos2, RawInput, Rect, Vec2};
use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockId, CodeToken, ConversationDocument, ConversationDocumentBuilder, DocumentLimits,
    Embed, EmbedKind, Inline, InlineStyle, ListItem, Node, Question, QuestionOption, StatusLine, TokenClass, ToolCall,
};
use horizon_core::AppearanceTheme;

use conversation_view::{ConversationAction, ConversationView, ConversationViewOptions};
use theme::ResolvedTheme;

struct GalleryConfig {
    initial_theme: ResolvedTheme,
    width: f32,
    height: f32,
    expand_tools: bool,
    scroll_bottom: bool,
    bench_4096: bool,
}

impl Default for GalleryConfig {
    fn default() -> Self {
        Self {
            initial_theme: ResolvedTheme::Dark,
            width: 1280.0,
            height: 900.0,
            expand_tools: false,
            scroll_bottom: false,
            bench_4096: false,
        }
    }
}

fn parse_args() -> GalleryConfig {
    let mut cfg = GalleryConfig::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--theme" => {
                if let Some(val) = args.next() {
                    cfg.initial_theme = match val.as_str() {
                        "light" | "day" => ResolvedTheme::Light,
                        _ => ResolvedTheme::Dark,
                    };
                }
            }
            "--width" => {
                if let Some(val) = args.next()
                    && let Ok(parsed) = val.parse::<f32>()
                    && parsed.is_finite()
                {
                    cfg.width = parsed.clamp(480.0, 3840.0);
                }
            }
            "--height" => {
                if let Some(val) = args.next()
                    && let Ok(parsed) = val.parse::<f32>()
                    && parsed.is_finite()
                {
                    cfg.height = parsed.clamp(400.0, 2160.0);
                }
            }
            "--expand-tools" => cfg.expand_tools = true,
            "--scroll-bottom" => cfg.scroll_bottom = true,
            "--bench-4096" => cfg.bench_4096 = true,
            _ => {}
        }
    }
    cfg
}

fn configure_gallery_fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let entries: [(&str, &'static [u8]); 4] = [
        ("inter", include_bytes!("../assets/fonts/InterVariable.ttf")),
        (
            "jetbrains-mono",
            include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
        ),
        (
            "noto-sans-cjk-sc",
            include_bytes!("../assets/fonts/NotoSansCJKsc-Regular.otf"),
        ),
        (
            "noto-sans-symbols-2",
            include_bytes!("../assets/fonts/NotoSansSymbols2-Regular.ttf"),
        ),
    ];
    for (name, bytes) in entries {
        fonts
            .font_data
            .insert(name.to_owned(), FontData::from_static(bytes).into());
    }
    let prop = fonts.families.entry(FontFamily::Proportional).or_default();
    prop.insert(0, "inter".to_owned());
    prop.insert(1, "noto-sans-cjk-sc".to_owned());
    prop.insert(2, "noto-sans-symbols-2".to_owned());

    let mono = fonts.families.entry(FontFamily::Monospace).or_default();
    mono.insert(0, "jetbrains-mono".to_owned());
    mono.insert(1, "noto-sans-cjk-sc".to_owned());
    mono.insert(2, "noto-sans-symbols-2".to_owned());
    fonts
}

fn plain(text: &str) -> Inline {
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

fn linked(text: &str, url: &str) -> Inline {
    Inline {
        text: text.to_owned(),
        style: InlineStyle::NONE,
        link: Some(url.to_owned()),
    }
}

fn gallery_rust_code_node() -> Node {
    let rust_code = concat!(
        "// Offset per row, so a table that crosses the DST change stays correct.\n",
        "pub fn local_rows(zone: &Zone, rows: &[TideRow]) -> Vec<LocalRow> {\n",
        "    rows.iter()\n",
        "        .map(|row| LocalRow {\n",
        "            at: row.at_utc + zone.offset_at(row.at_utc),\n",
        "            height_cm: row.height_cm,\n",
        "        })\n",
        "        .collect()\n",
        "}",
    );
    let mut rust_tokens = Vec::new();
    let mut push_tok = |needle: &str, after: usize, class: TokenClass| -> usize {
        if let Some(rel) = rust_code[after..].find(needle) {
            let start = after + rel;
            let end = start + needle.len();
            if let (Ok(s), Ok(e)) = (u32::try_from(start), u32::try_from(end)) {
                rust_tokens.push(CodeToken { range: s..e, class });
            }
            end
        } else {
            after
        }
    };
    let pos = push_tok(
        "// Offset per row, so a table that crosses the DST change stays correct.",
        0,
        TokenClass::Comment,
    );
    let pos = push_tok("pub fn", pos, TokenClass::Keyword);
    let pos = push_tok("local_rows", pos, TokenClass::Function);
    let pos = push_tok("Zone", pos, TokenClass::Type);
    let pos = push_tok("TideRow", pos, TokenClass::Type);
    let pos = push_tok("Vec", pos, TokenClass::Type);
    let pos = push_tok("LocalRow", pos, TokenClass::Type);
    let pos = push_tok("iter", pos, TokenClass::Function);
    let pos = push_tok("map", pos, TokenClass::Function);
    let pos = push_tok("LocalRow", pos, TokenClass::Type);
    let pos = push_tok("offset_at", pos, TokenClass::Function);
    let _ = push_tok("collect", pos, TokenClass::Function);

    Node::Code {
        language: Some("rust".to_owned()),
        text: rust_code.to_owned(),
        tokens: rust_tokens,
    }
}

fn gallery_tide_table_node() -> Node {
    Node::Table {
        head: vec![
            vec![plain("Tide")],
            vec![plain("Before")],
            vec![plain("After")],
            vec![plain("Height")],
        ],
        rows: vec![
            vec![
                vec![plain("High")],
                vec![plain("05:42")],
                vec![plain("04:42")],
                vec![plain("71 cm")],
            ],
            vec![
                vec![plain("Low")],
                vec![plain("11:58")],
                vec![plain("10:58")],
                vec![plain("23 cm")],
            ],
            vec![
                vec![plain("High")],
                vec![plain("18:07")],
                vec![plain("17:07")],
                vec![plain("71 cm")],
            ],
        ],
    }
}

fn gallery_agent_block() -> Block {
    Block {
        id: BlockId::new(1063),
        body: BlockBody::Agent(vec![
            Node::Paragraph(vec![
                plain("The table is built in UTC and then shifted by a fixed "),
                styled("+02:00", InlineStyle::CODE),
                plain(". That is right in summer and one hour late after the clocks go back on "),
                styled("25 October", InlineStyle::BOLD),
                plain(". Pull request: "),
                linked("#412 Document the tides endpoint", "https://example.com/pull/412"),
                plain("."),
            ]),
            Node::Heading {
                level: 3,
                text: vec![plain("What I changed")],
            },
            Node::List {
                ordered: false,
                start: 1,
                items: vec![
                    ListItem {
                        task: None,
                        nodes: vec![Node::Paragraph(vec![
                            styled("table.rs", InlineStyle::CODE),
                            plain(" now asks the zone for the offset of "),
                            styled("each row", InlineStyle::ITALIC),
                            plain(", not "),
                            styled("once per table", InlineStyle::STRIKETHROUGH),
                            plain("."),
                        ])],
                    },
                    ListItem {
                        task: None,
                        nodes: vec![Node::Paragraph(vec![plain(
                            "Added a test for the night the clocks change, when 02:00 to 03:00 happens twice.",
                        )])],
                    },
                ],
            },
            gallery_rust_code_node(),
            Node::Heading {
                level: 3,
                text: vec![plain("Result for Oslo, 25 October")],
            },
            gallery_tide_table_node(),
            Node::Quote(vec![Node::Paragraph(vec![plain(
                "Heights are in centimetres above chart datum. Times are local to the harbour.",
            )])]),
            Node::List {
                ordered: false,
                start: 1,
                items: vec![
                    ListItem {
                        task: Some(true),
                        nodes: vec![Node::Paragraph(vec![plain("Examples run against the test server")])],
                    },
                    ListItem {
                        task: Some(true),
                        nodes: vec![Node::Paragraph(vec![plain("Links checked")])],
                    },
                    ListItem {
                        task: Some(false),
                        nodes: vec![Node::Paragraph(vec![plain("Review by a person")])],
                    },
                ],
            },
            Node::Embed(Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new("tide-table-oslo.png"),
                width: 1280,
                height: 560,
                fallback: "The rendered table after the fix".to_owned(),
            }),
        ]),
    }
}

fn build_gallery_document() -> ConversationDocument {
    let mut builder = ConversationDocumentBuilder::new(1)
        .has_conversation_form(true)
        .status(StatusLine {
            text: "Running workspace tests... 42s · ↓ 1.2k tokens".to_owned(),
        })
        .unwrap_or_else(|_| ConversationDocumentBuilder::new(1).has_conversation_form(true));

    let _ = builder.push_block(Block {
        id: BlockId::new(1042),
        body: BlockBody::Person(vec![Node::Paragraph(vec![
            plain("The tide table for Oslo is one hour off after "),
            styled("25 October", InlineStyle::BOLD),
            plain(". Can you check "),
            styled("table.rs", InlineStyle::CODE),
            plain(" and fix it?"),
        ])]),
    });

    let _ = builder.push_block(Block {
        id: BlockId::new(1044),
        body: BlockBody::ToolRun(vec![
            ToolCall {
                name: "Read".to_owned(),
                argument: "crates/tide-core/src/table.rs".to_owned(),
                preview: vec!["Read 212 lines".to_owned()],
            },
            ToolCall {
                name: "Bash".to_owned(),
                argument: "cargo test -p tide-core dst".to_owned(),
                preview: vec!["test dst::autumn_shift ... FAILED".to_owned()],
            },
            ToolCall {
                name: "Read".to_owned(),
                argument: "crates/tide-core/src/zone.rs".to_owned(),
                preview: vec!["Read 96 lines".to_owned()],
            },
            ToolCall {
                name: "Update".to_owned(),
                argument: "crates/tide-core/src/table.rs".to_owned(),
                preview: vec!["Updated with 9 additions and 4 removals".to_owned()],
            },
            ToolCall {
                name: "Bash".to_owned(),
                argument: "cargo test -p tide-core dst".to_owned(),
                preview: vec!["test result: ok. 3 passed; 0 failed".to_owned()],
            },
            ToolCall {
                name: "Bash".to_owned(),
                argument: "scripts/render-table.sh oslo 2026-10-25".to_owned(),
                preview: vec!["Wrote out/tide-table-oslo.png".to_owned()],
            },
        ]),
    });

    let _ = builder.push_block(gallery_agent_block());

    let _ = builder.push_block(Block {
        id: BlockId::new(1090),
        body: BlockBody::Question(Question {
            title: "Which harbours should the picker show first?".to_owned(),
            prompt: Some("Choose the default ordering for the harbour list.".to_owned()),
            options: vec![
                QuestionOption {
                    label: "Nearest to the visitor".to_owned(),
                    description: None,
                    selected: true,
                },
                QuestionOption {
                    label: "Alphabetical".to_owned(),
                    description: None,
                    selected: false,
                },
                QuestionOption {
                    label: "Most viewed this week".to_owned(),
                    description: None,
                    selected: false,
                },
            ],
            multi_select: false,
            tabs: Vec::new(),
            review: Vec::new(),
            allow_free_text: false,
        }),
    });

    builder.build()
}

fn run_4096_benchmark() {
    let ctx = Context::default();
    ctx.set_fonts(configure_gallery_fonts());
    theme::apply(&ctx, AppearanceTheme::Dark);

    let mut builder = ConversationDocumentBuilder::new(1).has_conversation_form(true);
    for i in 0..DocumentLimits::MAX_BLOCKS {
        let id = u64::try_from(i).unwrap_or(0);
        let _ = builder.push_block(Block {
            id: BlockId::new(id),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&format!(
                "Block {i}: synthetic conversation turn for 4,096-block frame benchmark."
            ))])]),
        });
    }
    let doc = builder.build();
    let mut view = ConversationView::new(4096);
    let options = ConversationViewOptions::default();

    let run_one = |view: &mut ConversationView| {
        let mut out = conversation_view::ConversationViewOutput::default();
        let mut full = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 900.0))),
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    out = view.show(ui, &doc, options);
                });
            },
        );
        full.textures_delta.clear();
        out
    };

    // Warm up.
    let _ = run_one(&mut view);
    let _ = run_one(&mut view);

    view.reset_layout_stats();
    let iterations = 60_u32;
    let start = Instant::now();
    let mut last_visible = 0usize;
    for _ in 0..iterations {
        let out = run_one(&mut view);
        last_visible = out.visible_block_count;
    }
    let total_ms = start.elapsed().as_secs_f64() * 1000.0;
    let avg_ms = total_ms / f64::from(iterations);
    let stats = view.layout_stats();
    println!(
        "bench_4096: iterations={iterations} avg_ms={avg_ms:.3} visible_blocks={last_visible} hits={} misses={} evictions={}",
        stats.hits, stats.misses, stats.evictions
    );
}

struct GalleryApp {
    doc: ConversationDocument,
    view: ConversationView,
    active_theme: ResolvedTheme,
    options: ConversationViewOptions,
    preview_width: Option<f32>,
    last_action: String,
    scroll_bottom: bool,
    initial_scroll_applied: bool,
}

impl GalleryApp {
    fn new(cc: &eframe::CreationContext<'_>, cfg: &GalleryConfig) -> Self {
        cc.egui_ctx.set_fonts(configure_gallery_fonts());
        let pref = match cfg.initial_theme {
            ResolvedTheme::Dark => AppearanceTheme::Dark,
            ResolvedTheme::Light => AppearanceTheme::Light,
        };
        theme::apply(&cc.egui_ctx, pref);

        Self {
            doc: build_gallery_document(),
            view: ConversationView::new(1),
            active_theme: cfg.initial_theme,
            options: ConversationViewOptions {
                zoom: 1.0,
                expand_tool_runs_by_default: cfg.expand_tools,
                show_status_line: true,
                hide_trailing_question: false,
            },
            preview_width: None,
            last_action: "None".to_owned(),
            scroll_bottom: cfg.scroll_bottom,
            initial_scroll_applied: false,
        }
    }
}

impl GalleryApp {
    fn show_toolbar(&mut self, ui: &mut egui::Ui, ctx: &Context) {
        egui::Panel::top("gallery_toolbar")
            .frame(
                egui::Frame::new()
                    .fill(theme::TITLEBAR_BG())
                    .inner_margin(egui::Margin::symmetric(14, 8))
                    .stroke(egui::Stroke::new(1.0, theme::BORDER_SUBTLE())),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Conversation Gallery")
                            .size(13.5)
                            .color(theme::FG()),
                    );
                    ui.separator();

                    if ui
                        .selectable_label(self.active_theme == ResolvedTheme::Dark, "Night")
                        .clicked()
                    {
                        self.active_theme = ResolvedTheme::Dark;
                        theme::apply(ctx, AppearanceTheme::Dark);
                    }
                    if ui
                        .selectable_label(self.active_theme == ResolvedTheme::Light, "Day")
                        .clicked()
                    {
                        self.active_theme = ResolvedTheme::Light;
                        theme::apply(ctx, AppearanceTheme::Light);
                    }

                    ui.separator();
                    for (label, width) in [
                        ("Full", None),
                        ("1280", Some(1280.0)),
                        ("980", Some(980.0)),
                        ("720", Some(720.0)),
                    ] {
                        if ui.selectable_label(self.preview_width == width, label).clicked() {
                            self.preview_width = width;
                        }
                    }

                    ui.separator();
                    for zoom in [0.75_f32, 1.0, 1.25, 1.5] {
                        let label = format!("{}%", (zoom * 100.0).round());
                        if ui
                            .selectable_label((self.options.zoom - zoom).abs() < 0.01, label)
                            .clicked()
                        {
                            self.options.zoom = zoom;
                        }
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(format!("Action: {}", self.last_action))
                                .size(11.5)
                                .color(theme::FG_DIM()),
                        );
                    });
                });
            });
    }

    fn handle_actions(&mut self, ctx: &Context, actions: Vec<ConversationAction>) {
        for action in actions {
            match &action {
                ConversationAction::CopyCode { text, .. } => {
                    ctx.copy_text(text.clone());
                    self.last_action = format!("CopyCode ({} bytes)", text.len());
                }
                ConversationAction::LinkClicked(url) => {
                    self.last_action = format!("LinkClicked({url})");
                }
                ConversationAction::ToolRunToggled { block_id, expanded } => {
                    self.last_action = format!("ToolRunToggled({}, {expanded})", block_id.line());
                }
                ConversationAction::QuestionOptionChosen { block_id, option_index } => {
                    self.last_action = format!("QuestionOptionChosen({}, {option_index})", block_id.line());
                    if let Some(block) = self.doc.blocks.iter_mut().find(|b| b.id == *block_id)
                        && let BlockBody::Question(q) = &mut block.body
                    {
                        for (idx, opt) in q.options.iter_mut().enumerate() {
                            opt.selected = idx == *option_index;
                        }
                        self.doc.revision = self.doc.revision.saturating_add(1);
                    }
                }
                ConversationAction::EmbedOpenRequested { asset, .. } => {
                    self.last_action = format!("EmbedOpenRequested({})", asset.as_str());
                }
            }
        }
    }
}

impl eframe::App for GalleryApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if !self.initial_scroll_applied {
            if self.scroll_bottom {
                self.view.jump_to_latest();
            } else {
                self.view.set_scroll_offset_y(0.0);
            }
            self.initial_scroll_applied = true;
        }

        self.show_toolbar(ui, &ctx);

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::PANEL_BG()))
            .show(ui, |ui| {
                let avail = ui.available_rect_before_wrap();
                let target_rect = match self.preview_width {
                    Some(w) if w < avail.width() => {
                        let min_x = avail.center().x - w * 0.5;
                        Rect::from_min_size(Pos2::new(min_x, avail.min.y), Vec2::new(w, avail.height()))
                    }
                    _ => avail,
                };
                let mut output = conversation_view::ConversationViewOutput::default();
                ui.scope_builder(egui::UiBuilder::new().max_rect(target_rect), |ui| {
                    output = self.view.show(ui, &self.doc, self.options);
                });
                self.handle_actions(&ctx, output.actions);
            });
    }
}

fn main() -> eframe::Result {
    let cfg = parse_args();
    if cfg.bench_4096 {
        run_4096_benchmark();
        return Ok(());
    }

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Horizon Conversation Gallery")
            .with_inner_size([cfg.width, cfg.height]),
        ..eframe::NativeOptions::default()
    };

    eframe::run_native(
        "Horizon Conversation Gallery",
        native_options,
        Box::new(move |cc| Ok(Box::new(GalleryApp::new(cc, &cfg)))),
    )
}
