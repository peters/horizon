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
#[path = "../src/mono_text.rs"]
#[allow(dead_code)]
mod mono_text;
#[path = "../src/overflow_cue.rs"]
mod overflow_cue;
#[path = "../src/theme.rs"]
#[allow(dead_code)]
mod theme;
#[path = "../src/typeface.rs"]
#[allow(dead_code)]
mod typeface;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use egui::{Align, Context, FontData, FontDefinitions, FontFamily, Layout, Pos2, RawInput, Rect, Vec2};
use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockId, CodeToken, ConversationDocument, ConversationDocumentBuilder, DocumentLimits,
    Embed, EmbedKind, Inline, InlineStyle, ListItem, Node, Question, QuestionFocus, QuestionOption, StatusLine,
    TokenClass, ToolCall,
};
use horizon_core::AppearanceTheme;
use horizon_core::conversation_assets::{ConversationAssetRoots, ConversationImageWorker};
use std::sync::Arc;

use conversation_view::image_cache::ConversationImageCache;
use conversation_view::{ConversationAction, ConversationView, ConversationViewOptions};
use theme::ResolvedTheme;

struct GalleryConfig {
    initial_theme: ResolvedTheme,
    width: f32,
    height: f32,
    zoom: f32,
    expand_tools: bool,
    scroll_bottom: bool,
    scroll_y: Option<f32>,
    images_demo: bool,
    quiet_blocks: bool,
    bench_4096: bool,
    bench_images_20: bool,
    bench_images_30: bool,
}

impl Default for GalleryConfig {
    fn default() -> Self {
        Self {
            initial_theme: ResolvedTheme::Dark,
            width: 1280.0,
            height: 900.0,
            zoom: 1.0,
            expand_tools: false,
            scroll_bottom: false,
            scroll_y: None,
            images_demo: false,
            quiet_blocks: false,
            bench_4096: false,
            bench_images_20: false,
            bench_images_30: false,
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
                    cfg.width = parsed.clamp(360.0, 3840.0);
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
            "--zoom" => {
                if let Some(val) = args.next()
                    && let Ok(parsed) = val.parse::<f32>()
                    && parsed.is_finite()
                {
                    cfg.zoom = parsed.clamp(0.5, 3.0);
                }
            }
            "--expand-tools" => cfg.expand_tools = true,
            "--scroll-bottom" => cfg.scroll_bottom = true,
            "--scroll-y" => {
                if let Some(val) = args.next()
                    && let Ok(parsed) = val.parse::<f32>()
                    && parsed.is_finite()
                {
                    cfg.scroll_y = Some(parsed.max(0.0));
                }
            }
            "--images-demo" => cfg.images_demo = true,
            "--quiet-blocks" => cfg.quiet_blocks = true,
            "--bench-4096" => cfg.bench_4096 = true,
            "--bench-images-20" => cfg.bench_images_20 = true,
            "--bench-images-30" => cfg.bench_images_30 = true,
            _ => {}
        }
    }
    cfg
}

fn configure_gallery_fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "inter".to_owned(),
        typeface::interface_face(include_bytes!("../assets/fonts/InterVariable.ttf")).into(),
    );
    let entries: [(&str, &'static [u8]); 3] = [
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

    typeface::register_italic_face(&mut fonts);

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
            active_tab: None,
            review: Vec::new(),
            allow_free_text: false,
            focus: QuestionFocus::Choice,
            cursor: None,
        }),
    });

    let _ = builder.push_block(gallery_images_showcase_block());
    let _ = builder.push_block(gallery_ten_images_block());

    builder.build()
}

fn quiet_blocks_code_node() -> Node {
    let rust_code = concat!(
        "fn block_id(line: &LogicalLine) -> BlockId {\n",
        "    // Hash the joined text, never the rows.\n",
        "    let mut hasher = StableHasher::new();\n",
        "    hasher.write(line.text.as_bytes());\n",
        "    BlockId(hasher.finish())\n",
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
    let pos = push_tok("fn", 0, TokenClass::Keyword);
    let pos = push_tok("block_id", pos, TokenClass::Function);
    let pos = push_tok("LogicalLine", pos, TokenClass::Type);
    let pos = push_tok("BlockId", pos, TokenClass::Type);
    let pos = push_tok("// Hash the joined text, never the rows.", pos, TokenClass::Comment);
    let pos = push_tok("let mut", pos, TokenClass::Keyword);
    let pos = push_tok("StableHasher", pos, TokenClass::Type);
    let pos = push_tok("new", pos, TokenClass::Function);
    let pos = push_tok("write", pos, TokenClass::Function);
    let pos = push_tok("as_bytes", pos, TokenClass::Function);
    let pos = push_tok("BlockId", pos, TokenClass::Type);
    let _ = push_tok("finish", pos, TokenClass::Function);

    Node::Code {
        language: Some("rust".to_owned()),
        text: rust_code.to_owned(),
        tokens: rust_tokens,
    }
}

fn quiet_blocks_agent_block() -> Block {
    Block {
        id: BlockId::new(3003),
        body: BlockBody::Agent(vec![
            Node::Paragraph(vec![
                plain("Found it. "),
                styled("reflow()", InlineStyle::CODE),
                plain(" hashed each "),
                styled("visual row", InlineStyle::BOLD),
                plain(", so a paragraph that wrapped differently after a resize got new block IDs. Details are in "),
                linked("the test report", "https://example.com/report"),
                plain("."),
            ]),
            Node::Heading {
                level: 3,
                text: vec![plain("What changed")],
            },
            Node::List {
                ordered: false,
                start: 1,
                items: vec![
                    ListItem {
                        task: None,
                        nodes: vec![Node::Paragraph(vec![
                            plain("Soft-wrapped rows are joined into one logical line before hashing ("),
                            styled("join_soft_wraps", InlineStyle::CODE),
                            plain(")."),
                        ])],
                    },
                    ListItem {
                        task: None,
                        nodes: vec![Node::Paragraph(vec![plain(
                            "Block IDs come from the content, not from the column count.",
                        )])],
                    },
                    ListItem {
                        task: None,
                        nodes: vec![Node::Paragraph(vec![plain(
                            "Scrollback stays bounded at 24,000 lines.",
                        )])],
                    },
                ],
            },
            quiet_blocks_code_node(),
        ]),
    }
}

fn build_quiet_blocks_document() -> ConversationDocument {
    let mut builder = ConversationDocumentBuilder::new(1).has_conversation_form(true);

    let _ = builder.push_block(Block {
        id: BlockId::new(3001),
        body: BlockBody::Person(vec![Node::Paragraph(vec![plain("Fix it now")])]),
    });

    let _ = builder.push_block(Block {
        id: BlockId::new(3002),
        body: BlockBody::Person(vec![Node::Paragraph(vec![plain(
            "Why does the tide-pool parser drop wrapped lines when I resize the panel? Fix the hashing so reflow keeps every block ID stable across widths, and show me the exact timing numbers for 200, 120, and 60 columns.",
        )])]),
    });

    let _ = builder.push_block(quiet_blocks_agent_block());

    let _ = builder.push_block(Block {
        id: BlockId::new(3004),
        body: BlockBody::ToolRun(vec![
            ToolCall {
                name: "Read".to_owned(),
                argument: "crates/tide-pool/src/reflow.rs".to_owned(),
                preview: vec!["Read 148 lines".to_owned()],
            },
            ToolCall {
                name: "Edit".to_owned(),
                argument: "crates/tide-pool/src/reflow.rs".to_owned(),
                preview: vec!["Updated 12 lines".to_owned()],
            },
            ToolCall {
                name: "Bash".to_owned(),
                argument: "cargo test -p tide-pool reflow".to_owned(),
                preview: vec!["test result: ok. 14 passed; 0 failed".to_owned()],
            },
        ]),
    });

    let _ = builder.push_block(Block {
        id: BlockId::new(3005),
        body: BlockBody::ToolRun(vec![
            ToolCall {
                name: "Read".to_owned(),
                argument: "crates/tide-pool/src/hash.rs".to_owned(),
                preview: vec!["Read 64 lines".to_owned()],
            },
            ToolCall {
                name: "Bash".to_owned(),
                argument: "cargo test -p tide-pool bench_reflow".to_owned(),
                preview: vec!["200 cols: 3.1 ms · 120 cols: 3.4 ms · 60 cols: 4.0 ms".to_owned()],
            },
        ]),
    });

    let _ = builder.push_block(Block {
        id: BlockId::new(3006),
        body: BlockBody::Agent(vec![
            Node::Heading {
                level: 3,
                text: vec![plain("Result")],
            },
            Node::Table {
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
                    vec![
                        vec![plain("60 columns")],
                        vec![plain("1,204 of 1,204")],
                        vec![plain("4.0 ms")],
                    ],
                ],
            },
        ]),
    });

    builder.build()
}

fn build_images_demo_document(sent_dir: Option<&Path>) -> (ConversationDocument, Vec<AssetRef>) {
    let mut builder = ConversationDocumentBuilder::new(1).has_conversation_form(true);
    let _ = builder.push_block(Block {
        id: BlockId::new(2001),
        body: BlockBody::Person(vec![Node::Paragraph(vec![plain(
            "Render the wide and day conversation views, send both pictures, and show extreme aspect ratios and failure states.",
        )])]),
    });

    let mut sent_files = Vec::new();
    if let Some(dir) = sent_dir {
        let first = dir.join("wide-and-narrow.png");
        let second = dir.join("day-conversation.png");
        let marker_line = format!(
            "  › [image] {} (291KB) › [image] {} (298.3KB)",
            first.display(),
            second.display()
        );
        let lines = [
            "❯ Send both renders",
            "● Here are the two renders sent outside the panel working directory:",
            marker_line.as_str(),
            "  Both snapshots were saved with default dimensions.",
        ];
        let input = horizon_conversation::reader::TerminalLines::from_raw_lines(0, lines);
        let raw = horizon_conversation::reader::read(horizon_conversation::AgentKind::Claude, &input);
        sent_files = horizon_conversation::collect_agent_sent_files(&raw);
        let parsed = horizon_conversation::document::build_from_raw(&raw, None);
        if let Some(agent_block) = parsed
            .blocks
            .into_iter()
            .find(|b| matches!(b.body, BlockBody::Agent(_)))
        {
            let _ = builder.push_block(Block {
                id: BlockId::new(2010),
                body: agent_block.body,
            });
        }
    }

    let _ = builder.push_block(gallery_images_showcase_block());
    let _ = builder.push_block(gallery_ten_images_block());
    (builder.build(), sent_files)
}

fn gallery_images_showcase_block() -> Block {
    Block {
        id: BlockId::new(1100),
        body: BlockBody::Agent(vec![
            Node::Heading {
                level: 3,
                text: vec![plain("Image embeds and fallbacks")],
            },
            Node::Paragraph(vec![plain(
                "Wide, tall, tiny, huge (downscaled), missing, refused, and unknown-kind embeds:",
            )]),
            Node::Embed(Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new("wide-banner.png"),
                width: 1400,
                height: 200,
                fallback: "Wide banner".to_owned(),
            }),
            Node::Embed(Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new("tall-chart.png"),
                width: 320,
                height: 960,
                fallback: "Tall chart".to_owned(),
            }),
            Node::Embed(Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new("tiny-icon.png"),
                width: 48,
                height: 48,
                fallback: "Tiny icon".to_owned(),
            }),
            Node::Embed(Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new("huge-4096.png"),
                width: 4096,
                height: 4096,
                fallback: "Huge 4096x4096 chart (budget-scaled)".to_owned(),
            }),
            Node::Embed(Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new("huge-map.png"),
                width: 2400,
                height: 1600,
                fallback: "Huge map (downscaled)".to_owned(),
            }),
            Node::Embed(Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new("missing-shot.png"),
                width: 0,
                height: 0,
                fallback: "Missing screenshot".to_owned(),
            }),
            Node::Embed(Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new("../outside-secret.png"),
                width: 0,
                height: 0,
                fallback: "Refused path".to_owned(),
            }),
            Node::Embed(Embed {
                kind: EmbedKind::Other("gpkg".to_owned()),
                asset: AssetRef::new("harbours.gpkg"),
                width: 0,
                height: 0,
                fallback: "2.4 MB".to_owned(),
            }),
        ]),
    }
}

fn gallery_ten_images_block() -> Block {
    let mut nodes = vec![Node::Heading {
        level: 3,
        text: vec![plain("Ten images in one message")],
    }];
    for i in 1..=10u32 {
        nodes.push(Node::Embed(Embed {
            kind: EmbedKind::Image,
            asset: AssetRef::new(format!("batch-{i:02}.png")),
            width: 320,
            height: 120,
            fallback: format!("Batch image {i}"),
        }));
    }
    Block {
        id: BlockId::new(1120),
        body: BlockBody::Agent(nodes),
    }
}

fn write_synthetic_png(path: &Path, width: u32, height: u32, accent: [u8; 3]) {
    let Ok(file) = fs::File::create(path) else {
        return;
    };
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let Ok(mut writer) = encoder.write_header() else {
        return;
    };
    let mut data = vec![0u8; (width as usize) * (height as usize) * 4];
    for y in 0..height {
        for x in 0..width {
            let idx = ((y as usize) * (width as usize) + (x as usize)) * 4;
            let gx = u8::try_from(x * 255 / width.max(1)).unwrap_or(255);
            let gy = u8::try_from(y * 255 / height.max(1)).unwrap_or(255);
            let grid = u8::from(x % 32 == 0 || y % 32 == 0);
            let r = accent[0].saturating_add(gx / 4).saturating_add(grid * 24);
            let g = accent[1].saturating_add(gy / 4).saturating_add(grid * 24);
            let b = accent[2].saturating_add((gx ^ gy) / 6).saturating_add(grid * 24);
            data[idx] = r;
            data[idx + 1] = g;
            data[idx + 2] = b;
            data[idx + 3] = 255;
        }
    }
    let _ = writer.write_image_data(&data);
}

fn populate_gallery_fixtures(dir: &Path) {
    write_synthetic_png(&dir.join("tide-table-oslo.png"), 1280, 560, [26, 54, 110]);
    write_synthetic_png(&dir.join("wide-banner.png"), 1400, 200, [34, 96, 88]);
    write_synthetic_png(&dir.join("tall-chart.png"), 320, 960, [86, 48, 118]);
    write_synthetic_png(&dir.join("tiny-icon.png"), 48, 48, [180, 92, 36]);
    write_synthetic_png(&dir.join("huge-4096.png"), 4096, 4096, [48, 86, 134]);
    write_synthetic_png(&dir.join("huge-map.png"), 2400, 1600, [42, 72, 128]);
    for i in 1..=10u8 {
        let shift = i.wrapping_mul(17);
        write_synthetic_png(
            &dir.join(format!("batch-{i:02}.png")),
            320,
            120,
            [30u8.wrapping_add(shift), 70, 140u8.wrapping_sub(shift / 2)],
        );
    }
}

fn run_cached_images_benchmark(image_count: usize) {
    let Ok(tmp) = tempfile::TempDir::new() else {
        return;
    };
    let mut builder = ConversationDocumentBuilder::new(1).has_conversation_form(true);
    let mut assets = Vec::new();
    for i in 0..image_count {
        let id = u64::try_from(i).unwrap_or(0);
        let name = format!("bench-{i:02}.png");
        write_synthetic_png(&tmp.path().join(&name), 320, 64, [40, 90, 160]);
        let asset = AssetRef::new(name);
        assets.push(asset.clone());
        let _ = builder.push_block(Block {
            id: BlockId::new(id + 1),
            body: BlockBody::Agent(vec![Node::Embed(Embed {
                kind: EmbedKind::Image,
                asset,
                width: 320,
                height: 64,
                fallback: format!("bench-{i:02}"),
            })]),
        });
    }
    let doc = builder.build();

    let ctx = Context::default();
    ctx.set_fonts(configure_gallery_fonts());
    theme::apply(&ctx, AppearanceTheme::Dark);

    let mut view = ConversationView::new(2020 + u64::try_from(image_count).unwrap_or(0));
    let image_worker = ConversationImageWorker::new();
    let mut cache = ConversationImageCache::with_shared_worker(
        ConversationAssetRoots::for_panel(Some(tmp.path().to_path_buf())),
        image_worker.client(None),
    );
    let options = ConversationViewOptions::default();
    // Tall viewport so all `image_count` images are simultaneously visible.
    #[allow(clippy::cast_precision_loss)]
    let viewport_h = ((image_count as f32) * 140.0).max(2600.0);
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, viewport_h));

    let run_one = |view: &mut ConversationView, cache: &mut ConversationImageCache| {
        let mut out = conversation_view::ConversationViewOutput::default();
        let mut full = ctx.run_ui(
            RawInput {
                screen_rect: Some(screen),
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    out = view.show_with_embed_painter(ui, &doc, options, cache);
                });
            },
        );
        full.textures_delta.clear();
        out
    };

    // Wait until all textures are uploaded and warm in the cache.
    let expected_uploads = u64::try_from(assets.len()).unwrap_or(u64::MAX);
    let deadline = Instant::now() + Duration::from_secs(15);
    while cache.stats().uploads < expected_uploads && Instant::now() < deadline {
        let _ = run_one(&mut view, &mut cache);
        std::thread::sleep(Duration::from_millis(5));
    }
    // Two warm frames.
    let _ = run_one(&mut view, &mut cache);
    let _ = run_one(&mut view, &mut cache);

    let iterations = 120_u32;
    let start = Instant::now();
    let mut visible = 0usize;
    for _ in 0..iterations {
        let out = run_one(&mut view, &mut cache);
        visible = out.visible_block_count;
    }
    let avg_ms = (start.elapsed().as_secs_f64() * 1000.0) / f64::from(iterations);
    let stats = cache.stats();
    println!(
        "bench_images_{image_count}: iterations={iterations} avg_ms={avg_ms:.3} visible_blocks={visible} uploads={} texture_bytes={}",
        stats.uploads, stats.texture_bytes_used
    );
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
    _fixtures_dir: Option<tempfile::TempDir>,
    doc: ConversationDocument,
    view: ConversationView,
    _image_worker: ConversationImageWorker,
    image_cache: ConversationImageCache,
    active_theme: ResolvedTheme,
    options: ConversationViewOptions,
    preview_width: Option<f32>,
    last_action: String,
    scroll_bottom: bool,
    scroll_y: Option<f32>,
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

        let fixtures_dir = tempfile::TempDir::new().ok();
        let cwd = fixtures_dir.as_ref().map(|d| d.path().join("workspace"));
        let sent_dir = fixtures_dir.as_ref().map(|d| d.path().join("agent-sent"));
        if let (Some(root), Some(workspace), Some(sent)) = (&fixtures_dir, &cwd, &sent_dir) {
            let _ = fs::create_dir_all(workspace);
            let _ = fs::create_dir_all(sent);
            populate_gallery_fixtures(workspace);
            // Two pictures outside the workspace root sent by the agent in one answer.
            write_synthetic_png(&sent.join("wide-and-narrow.png"), 960, 360, [36, 86, 138]);
            write_synthetic_png(&sent.join("day-conversation.png"), 840, 520, [132, 86, 48]);
            // Create a real image file outside the allowed workspace root so the
            // refused state (`../outside-secret.png`) exercises root confinement.
            write_synthetic_png(&root.path().join("outside-secret.png"), 320, 120, [140, 42, 42]);
        }
        let (doc, sent_files) = if cfg.images_demo {
            build_images_demo_document(sent_dir.as_deref())
        } else if cfg.quiet_blocks {
            (build_quiet_blocks_document(), Vec::new())
        } else {
            (build_gallery_document(), Vec::new())
        };
        let mut roots = ConversationAssetRoots::for_panel(cwd);
        roots.agent_sent_files = sent_files;

        let image_worker = ConversationImageWorker::new();
        let wake_ctx = cc.egui_ctx.clone();
        let image_client = image_worker.client(Some(Arc::new(move || wake_ctx.request_repaint())));
        Self {
            _fixtures_dir: fixtures_dir,
            doc,
            view: ConversationView::new(1),
            _image_worker: image_worker,
            image_cache: ConversationImageCache::with_shared_worker(roots, image_client),
            active_theme: cfg.initial_theme,
            options: ConversationViewOptions {
                zoom: cfg.zoom,
                expand_tool_runs_by_default: cfg.expand_tools,
                ..ConversationViewOptions::default()
            },
            preview_width: None,
            last_action: "None".to_owned(),
            scroll_bottom: cfg.scroll_bottom,
            scroll_y: cfg.scroll_y,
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
                            .size(14.0)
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
                ConversationAction::EmbedDownloadRequested { asset, .. } => {
                    self.last_action = format!("EmbedDownloadRequested({})", asset.as_str());
                }
                ConversationAction::EmbedDownloadCancelRequested { asset, .. } => {
                    self.last_action = format!("EmbedDownloadCancelRequested({})", asset.as_str());
                }
                ConversationAction::EmbedSavedOpenRequested { asset, .. } => {
                    self.last_action = format!("EmbedSavedOpenRequested({})", asset.as_str());
                }
                ConversationAction::EmbedShowInFolderRequested { asset, .. } => {
                    self.last_action = format!("EmbedShowInFolderRequested({})", asset.as_str());
                }
            }
        }
    }
}

impl eframe::App for GalleryApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if !self.initial_scroll_applied {
            if let Some(y) = self.scroll_y {
                self.view.set_scroll_offset_y(y);
            } else if self.scroll_bottom {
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
                    output = self
                        .view
                        .show_with_embed_painter(ui, &self.doc, self.options, &mut self.image_cache);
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
    if cfg.bench_images_20 {
        run_cached_images_benchmark(20);
        return Ok(());
    }
    if cfg.bench_images_30 {
        run_cached_images_benchmark(30);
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
