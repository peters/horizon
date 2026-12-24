use std::sync::Arc;

use egui::epaint::{ClippedShape, Shape};
use egui::{
    Context, CursorIcon, Event, Galley, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, RawInput,
    Rect, TouchPhase, Vec2, pos2,
};
use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockId, ConversationDocument, DocumentLimits, Embed, EmbedKind, ListItem, Node,
    Question, QuestionFocus, QuestionOption, ToolCall,
};

use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::ResolvedTheme;

use super::inline::glyph_hit_rect;
use super::tests::{linked, plain, test_ctx};
use super::{ConversationAction, ConversationView, ConversationViewOptions, ConversationViewOutput};

mod table_links;

struct HitFrame {
    output: ConversationViewOutput,
    shapes: Vec<ClippedShape>,
    cursor: CursorIcon,
}

struct HitHarness<'a> {
    ctx: &'a Context,
    size: Vec2,
    view: &'a mut ConversationView,
    doc: &'a ConversationDocument,
    options: ConversationViewOptions,
}

impl HitHarness<'_> {
    fn frame(&mut self, events: Vec<Event>) -> HitFrame {
        let mut output = ConversationViewOutput::default();
        let full = self
            .ctx
            .run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                    events,
                    ..RawInput::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        output = self.view.show(ui, self.doc, self.options);
                    });
                },
            )
            .discard_textures();
        HitFrame {
            output,
            shapes: full.shapes,
            cursor: full.platform_output.cursor_icon,
        }
    }

    fn hover(&mut self, pos: Pos2) -> HitFrame {
        self.frame(vec![Event::PointerMoved(pos)])
    }

    fn click(&mut self, pos: Pos2) -> HitFrame {
        let _ = self.frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ]);
        self.frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ])
    }

    fn assert_hits_link(&mut self, pos: Pos2, expected_url: &str, label: &str) {
        let hovered = self.hover(pos);
        assert_eq!(
            hovered.cursor,
            CursorIcon::PointingHand,
            "{label}: expected pointing hand cursor at {pos:?}"
        );
        let clicked = self.click(pos);
        assert_eq!(
            clicked.output.actions,
            vec![ConversationAction::LinkClicked(expected_url.to_owned())],
            "{label}: expected LinkClicked at {pos:?}"
        );
    }

    fn assert_misses_link(&mut self, pos: Pos2, label: &str) {
        let hovered = self.hover(pos);
        assert_ne!(
            hovered.cursor,
            CursorIcon::PointingHand,
            "{label}: unexpected pointing hand cursor at {pos:?}"
        );
        let clicked = self.click(pos);
        assert!(
            clicked.output.actions.is_empty(),
            "{label}: unexpected action at {pos:?}: {:?}",
            clicked.output.actions
        );
    }

    fn assert_link_boundary_halves(
        &mut self,
        origin: Pos2,
        galley: &Galley,
        link_start: usize,
        link_end: usize,
        url: &str,
        tag: &str,
    ) {
        let (_, before) = glyph_screen_rect(origin, galley, link_start - 1);
        let (_, first) = glyph_screen_rect(origin, galley, link_start);
        let (_, last) = glyph_screen_rect(origin, galley, link_end - 1);
        let (_, after) = glyph_screen_rect(origin, galley, link_end);

        for (label, pos) in [
            ("before left", left_half(before)),
            ("before right", right_half(before)),
            ("after left", left_half(after)),
            ("after right", right_half(after)),
        ] {
            self.assert_misses_link(pos, &format!("{tag} {label}"));
        }
        for (label, pos) in [
            ("first left", left_half(first)),
            ("first right", right_half(first)),
            ("last left", left_half(last)),
            ("last right", right_half(last)),
        ] {
            self.assert_hits_link(pos, url, &format!("{tag} {label}"));
        }
    }
}

fn find_text_galley(shapes: &[ClippedShape], needle: &str) -> Option<(Pos2, Arc<Galley>)> {
    fn visit(shape: &Shape, needle: &str) -> Option<(Pos2, Arc<Galley>)> {
        match shape {
            Shape::Text(text_shape) if text_shape.galley.text().contains(needle) => {
                Some((text_shape.pos, Arc::clone(&text_shape.galley)))
            }
            Shape::Vec(children) => children.iter().find_map(|child| visit(child, needle)),
            _ => None,
        }
    }

    shapes.iter().find_map(|clipped| visit(&clipped.shape, needle))
}

fn find_text_rect(shapes: &[ClippedShape], needle: &str) -> Option<Rect> {
    find_text_galley(shapes, needle).map(|(pos, galley)| Rect::from_min_size(pos, galley.size()))
}

fn collect_exact_text_rects(shape: &Shape, exact: &str, out: &mut Vec<Rect>) {
    match shape {
        Shape::Text(text) if text.galley.text() == exact => {
            out.push(Rect::from_min_size(text.pos, text.galley.size()));
        }
        Shape::Vec(children) => {
            for child in children {
                collect_exact_text_rects(child, exact, out);
            }
        }
        _ => {}
    }
}

fn glyph_screen_rect(origin: Pos2, galley: &Galley, target_char_index: usize) -> (usize, Rect) {
    let mut row_start = 0usize;
    for (row_idx, row) in galley.rows.iter().enumerate() {
        let count = row.glyphs.len();
        if target_char_index >= row_start && target_char_index < row_start + count {
            let glyph = &row.glyphs[target_char_index - row_start];
            let local = glyph_hit_rect(row, glyph);
            return (row_idx, local.translate(origin.to_vec2()));
        }
        row_start += usize::from(row.char_count_including_newline());
    }
    panic!("char index {target_char_index} not found in galley {:?}", galley.text());
}

fn left_half(rect: Rect) -> Pos2 {
    pos2(rect.min.x + rect.width() * 0.25, rect.center().y)
}

fn right_half(rect: Rect) -> Pos2 {
    pos2(rect.min.x + rect.width() * 0.75, rect.center().y)
}

#[test]
fn renderer_rejects_every_disallowed_link_class_on_hover_and_click() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let size = Vec2::new(900.0, 400.0);
    let options = ConversationViewOptions::default();

    let over_limit = format!("https://example.com/{}", "a".repeat(DocumentLimits::MAX_TEXT_BYTES));
    let bad_cases: &[(&str, &str)] = &[
        ("http scheme", "http://example.com/a"),
        ("hidden local target", "http://demo-hub:8846/#plan"),
        ("file scheme", "file:///etc/passwd"),
        ("javascript scheme", "javascript:alert(1)"),
        ("data scheme", "data:text/html,hi"),
        ("empty host bare", "https://"),
        ("empty host slash", "https:///etc/passwd"),
        ("empty host port", "https://:443/path"),
        ("leading dot host", "https://.example.com/path"),
        ("over length limit", over_limit.as_str()),
        ("c0 newline", "https://example.com/\nfoo"),
        ("c0 nul", "https://example.com/\u{0000}x"),
        ("c0 del", "https://example.com/\x7f"),
        ("c1 nel", "https://example.com/\u{0085}x"),
        ("c1 u+009f", "https://example.com/\u{009F}x"),
        ("leading space", " https://example.com"),
        ("embedded space", "https://example.com/a b"),
        ("unicode nbsp", "https://example.com/\u{00A0}x"),
        ("zwsp u+200b", "https://example.com/\u{200B}x"),
        ("bidi rlo u+202e", "https://example.com/\u{202E}x"),
        ("bidi isolate u+2066", "https://example.com/\u{2066}x"),
        ("bom u+feff", "https://example.com/\u{FEFF}x"),
    ];

    for (idx, &(label, bad_url)) in bad_cases.iter().enumerate() {
        let ctx = test_ctx();
        let mut view = ConversationView::new(300 + idx as u64);
        let doc = ConversationDocument {
            has_conversation_form: true,
            blocks: vec![Block {
                id: BlockId::new(1),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![linked("bad-target", bad_url)])]),
            }],
            revision: 1,
            ..ConversationDocument::default()
        };
        let mut h = HitHarness {
            ctx: &ctx,
            size,
            view: &mut view,
            doc: &doc,
            options,
        };
        let frame = h.frame(Vec::new());
        let rect = find_text_rect(&frame.shapes, "bad-target").expect("link text rect");
        h.assert_misses_link(rect.center(), label);
    }

    let ctx = test_ctx();
    let mut view = ConversationView::new(399);
    let ok_url = "HTTPS://Example.COM/docs";
    let ok_doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![linked("good-target", ok_url)])]),
        }],
        revision: 1,
        ..ConversationDocument::default()
    };
    let mut h = HitHarness {
        ctx: &ctx,
        size,
        view: &mut view,
        doc: &ok_doc,
        options,
    };
    let frame = h.frame(Vec::new());
    let rect = find_text_rect(&frame.shapes, "good-target").expect("good link rect");
    h.assert_hits_link(rect.center(), ok_url, "uppercase https scheme");
}

#[test]
fn link_hit_test_matches_exact_glyph_bounds_for_hover_and_click() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(401);
    let url = "https://example.com/docs";
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![
                plain("See "),
                linked("docs", url),
                plain(" now."),
            ])]),
        }],
        revision: 1,
        ..ConversationDocument::default()
    };
    let mut h = HitHarness {
        ctx: &ctx,
        size: Vec2::new(900.0, 400.0),
        view: &mut view,
        doc: &doc,
        options: ConversationViewOptions::default(),
    };

    let frame = h.frame(Vec::new());
    let (origin, galley) = find_text_galley(&frame.shapes, "See docs now.").expect("paragraph galley");
    h.assert_link_boundary_halves(origin, &galley, 4, 8, url, "inline");

    let (_, first_link_rect) = glyph_screen_rect(origin, &galley, 4);
    let row = &galley.rows[0];
    let row_top = origin.y + row.pos.y;
    let row_bottom = row_top + row.size.y;
    assert!(first_link_rect.min.y > row_top + 0.5);
    assert!(row_bottom > first_link_rect.max.y + 0.5);
    h.assert_misses_link(pos2(first_link_rect.center().x, row_top + 0.25), "line gap above");
    h.assert_misses_link(pos2(first_link_rect.center().x, row_bottom - 0.25), "line gap below");

    let (_, end_rect) = glyph_screen_rect(origin, &galley, 12);
    h.assert_misses_link(pos2(end_rect.max.x + 12.0, end_rect.center().y), "past end of row");
}

#[test]
fn visible_local_address_clicks_keep_the_port_and_fragment_after_wrapping() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(927);
    let url = "http://demo-hub:8846/archive/project-tides/weekly#plan";
    let prefix = "Se blå (";
    let text = format!("{prefix}{url}). Help");
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![
                plain(prefix),
                plain(&url[..17]),
                plain(&url[17..]),
                plain("). "),
                linked("Help", "https://example.org/help"),
            ])]),
        }],
        revision: 1,
        ..ConversationDocument::default()
    };
    let mut h = HitHarness {
        ctx: &ctx,
        size: Vec2::new(260.0, 500.0),
        view: &mut view,
        doc: &doc,
        options: ConversationViewOptions::default(),
    };

    let frame = h.frame(Vec::new());
    let (origin, galley) = find_text_galley(&frame.shapes, &text).expect("plain address");
    let start = prefix.chars().count();
    let end = start + url.len();
    let (first, _) = glyph_screen_rect(origin, &galley, start);
    let (last, _) = glyph_screen_rect(origin, &galley, end - 1);
    assert!(last > first);
    h.assert_link_boundary_halves(origin, &galley, start, end, url, "local address");
    let (_, help) = glyph_screen_rect(origin, &galley, end + 3);
    h.assert_hits_link(help.center(), "https://example.org/help", "neighboring link");
}

#[test]
fn raw_reply_address_hit_boxes_follow_the_complete_visible_target() {
    let _guard = with_theme(ResolvedTheme::Dark);
    for url in ["http://demo-hub:8846/#plan", "https://example.invalid:8443/kart#plan"] {
        let prefix = "[Se blått kart](";
        let text = format!("{prefix}{url})");
        let ctx = test_ctx();
        let mut view = ConversationView::new(929);
        let doc = ConversationDocument {
            has_conversation_form: true,
            blocks: vec![Block {
                id: BlockId::new(1),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&text)])]),
            }],
            revision: 1,
            ..ConversationDocument::default()
        };
        for width in [195.0, 760.0] {
            let mut h = HitHarness {
                ctx: &ctx,
                size: Vec2::new(width, 500.0),
                view: &mut view,
                doc: &doc,
                options: ConversationViewOptions::default(),
            };
            let frame = h.frame(Vec::new());
            assert_eq!(frame.output.actions, []);
            let (origin, galley) = find_text_galley(&frame.shapes, &text).expect("unchanged reply");
            let start = prefix.chars().count();
            let end = start + url.len();
            let (first, _) = glyph_screen_rect(origin, &galley, start);
            let (last, _) = glyph_screen_rect(origin, &galley, end - 1);
            assert_eq!(last > first, width < 200.0);
            h.assert_link_boundary_halves(origin, &galley, start, end, url, "address");
            for index in 0..end {
                let (_, glyph) = glyph_screen_rect(origin, &galley, index);
                if index < start {
                    h.assert_misses_link(glyph.center(), "label");
                } else {
                    h.assert_hits_link(glyph.center(), url, "address");
                }
            }
        }
    }
}

#[test]
fn raw_reply_address_keeps_code_prompts_and_examples_inert() {
    use horizon_conversation::InlineStyle;

    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(930);
    let url = "http://demo-hub:8846/#plan";
    let text = format!("[Map]({url})");
    let paragraph = Node::Paragraph(vec![plain(&text)]);
    let mut colored = plain(url);
    colored.style = InlineStyle::CODE;
    let mut bold = plain(&text);
    bold.style = InlineStyle::BOLD;
    let multiline = format!("{}{text}", "line\n".repeat(32));
    let cases = [
        BlockBody::Person(vec![paragraph.clone()]),
        BlockBody::Agent(vec![Node::Quote(vec![paragraph])]),
        BlockBody::Agent(vec![Node::Heading {
            level: 2,
            text: vec![plain(&text)],
        }]),
        BlockBody::Agent(vec![Node::Paragraph(vec![bold])]),
        BlockBody::Agent(vec![Node::Paragraph(vec![plain("[Map]("), colored, plain(")")])]),
        BlockBody::Agent(vec![Node::Paragraph(vec![linked(&text, "file:///example")])]),
        BlockBody::Agent(vec![Node::Paragraph(vec![plain(&format!("Example: {text}"))])]),
        BlockBody::Agent(vec![Node::Paragraph(vec![plain(&multiline)])]),
    ];
    for (index, body) in cases.into_iter().enumerate() {
        let doc = ConversationDocument {
            has_conversation_form: true,
            blocks: vec![Block {
                id: BlockId::new(1),
                body,
            }],
            revision: index as u64 + 1,
            ..ConversationDocument::default()
        };
        let mut h = HitHarness {
            ctx: &ctx,
            size: Vec2::new(760.0, 1400.0),
            view: &mut view,
            doc: &doc,
            options: ConversationViewOptions::default(),
        };
        let frame = h.frame(Vec::new());
        let (origin, galley) = find_text_galley(&frame.shapes, url).expect("literal example");
        let start = galley.text().find(url).expect("visible URL");
        let (_, glyph) = glyph_screen_rect(origin, &galley, start);
        h.assert_misses_link(glyph.center(), "ineligible reply");
    }
}

#[test]
fn visible_local_address_is_inert_in_prompts_and_invalid_replies() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(928);
    let address = "http://demo-hub:8846/#plan";
    let tail = "@other";
    let cases = [
        BlockBody::Person(vec![Node::Paragraph(vec![plain(address)])]),
        BlockBody::Agent(vec![Node::Paragraph(vec![plain(address), plain(tail)])]),
        BlockBody::Agent(vec![Node::Paragraph(vec![linked(address, "file:///example")])]),
    ];
    for (index, body) in cases.into_iter().enumerate() {
        let doc = ConversationDocument {
            has_conversation_form: true,
            blocks: vec![Block {
                id: BlockId::new(1),
                body,
            }],
            revision: index as u64 + 1,
            ..ConversationDocument::default()
        };
        let mut h = HitHarness {
            ctx: &ctx,
            size: Vec2::new(760.0, 360.0),
            view: &mut view,
            doc: &doc,
            options: ConversationViewOptions::default(),
        };
        let frame = h.frame(Vec::new());
        let (origin, galley) = find_text_galley(&frame.shapes, address).expect("unchanged text");
        let (_, first) = glyph_screen_rect(origin, &galley, 1);
        h.assert_misses_link(first.center(), "ineligible address");
    }
}

#[test]
fn wrapped_link_hit_test_spans_two_rows_without_bleeding_into_neighbors() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(402);
    let url = "https://example.com/manual";
    let prefix = "Prefix ";
    let link_text = "documentation-guide reference-manual";
    let suffix = " trailing plain words that wrap onto another line.";
    let link_start = prefix.chars().count();
    let link_end = link_start + link_text.chars().count();

    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![
                plain(prefix),
                linked(link_text, url),
                plain(suffix),
            ])]),
        }],
        revision: 1,
        ..ConversationDocument::default()
    };
    let mut h = HitHarness {
        ctx: &ctx,
        size: Vec2::new(260.0, 500.0),
        view: &mut view,
        doc: &doc,
        options: ConversationViewOptions::default(),
    };

    let frame = h.frame(Vec::new());
    let (origin, galley) = find_text_galley(&frame.shapes, "Prefix documentation-guide").expect("wrapped galley");
    let (first_row, first_rect) = glyph_screen_rect(origin, &galley, link_start);
    let (last_row, last_rect) = glyph_screen_rect(origin, &galley, link_end - 1);
    assert!(last_row > first_row, "link should wrap across at least two rows");

    h.assert_link_boundary_halves(origin, &galley, link_start, link_end, url, "wrapped");

    let gap_y = f32::midpoint(first_rect.max.y, last_rect.min.y);
    h.assert_misses_link(pos2(first_rect.center().x, gap_y), "gap between wrapped rows");

    let total_chars = galley.text().chars().count();
    let (tail_row, tail_rect) = glyph_screen_rect(origin, &galley, total_chars - 2);
    assert!(tail_row > last_row);
    h.assert_misses_link(left_half(tail_rect), "wrapped plain continuation");
}

#[test]
fn narrow_person_bubble_keeps_wrapped_link_boundaries_and_long_words() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(415);
    let url = "https://example.com/manual";
    let prefix = "See (";
    let suffix = ") ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let doc = ConversationDocument::from_parts(
        true,
        vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Person(vec![Node::Paragraph(vec![
                plain(prefix),
                linked(url, url),
                plain(suffix),
            ])]),
        }],
        None,
        1,
        Vec::new(),
    );
    let mut h = HitHarness {
        ctx: &ctx,
        size: Vec2::new(320.0, 900.0),
        view: &mut view,
        doc: &doc,
        options: ConversationViewOptions {
            zoom: 2.0,
            ..ConversationViewOptions::default()
        },
    };
    let frame = h.frame(Vec::new());
    let (origin, galley) = find_text_galley(&frame.shapes, url).expect("message");
    let start = prefix.chars().count();
    let end = start + url.chars().count();
    let (first, _) = glyph_screen_rect(origin, &galley, start);
    let (last, _) = glyph_screen_rect(origin, &galley, end - 1);
    assert!(first < last);
    let text = galley.rows.iter().map(|row| row.text()).collect::<String>();
    assert_eq!(text, format!("{prefix}{url}{suffix}"));
    assert!(
        galley
            .rows
            .iter()
            .all(|row| row.size.x <= galley.job.wrap.max_width + 1.0)
    );
    h.assert_link_boundary_halves(origin, &galley, start, end, url, "narrow bubble");
}

#[test]
fn table_cell_and_list_item_link_hit_tests_are_exact() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(403);
    let table_url = "https://example.com/api";
    let list_url = "https://example.com/spec";
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![
                Node::Table {
                    head: vec![vec![plain("Resource")]],
                    rows: vec![vec![vec![plain("Go "), linked("api", table_url), plain(" v2")]]],
                },
                Node::List {
                    ordered: false,
                    start: 1,
                    items: vec![ListItem {
                        task: Some(true),
                        nodes: vec![Node::Paragraph(vec![
                            plain("Check "),
                            linked("spec", list_url),
                            plain(" item"),
                        ])],
                    }],
                },
            ]),
        }],
        revision: 1,
        ..ConversationDocument::default()
    };
    let mut h = HitHarness {
        ctx: &ctx,
        size: Vec2::new(900.0, 600.0),
        view: &mut view,
        doc: &doc,
        options: ConversationViewOptions::default(),
    };

    let frame = h.frame(Vec::new());
    let (t_origin, t_galley) = find_text_galley(&frame.shapes, "Go api v2").expect("table cell galley");
    h.assert_link_boundary_halves(t_origin, &t_galley, 3, 6, table_url, "table");

    let (l_origin, l_galley) = find_text_galley(&frame.shapes, "Check spec item").expect("list item galley");
    let (_, l_first) = glyph_screen_rect(l_origin, &l_galley, 6);
    h.assert_misses_link(pos2(l_origin.x - 14.0, l_first.center().y), "task checkbox");
    h.assert_link_boundary_halves(l_origin, &l_galley, 6, 10, list_url, "list");
}

#[test]
fn code_copy_button_hit_test_respects_edges() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(404);
    let block_id = BlockId::new(10);
    let code_text = "fn tide() -> u32 { 42 }";
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: block_id,
            body: BlockBody::Agent(vec![Node::Code {
                language: Some("rust".to_owned()),
                text: code_text.to_owned(),
                tokens: Vec::new(),
            }]),
        }],
        revision: 1,
        ..ConversationDocument::default()
    };
    let mut h = HitHarness {
        ctx: &ctx,
        size: Vec2::new(900.0, 400.0),
        view: &mut view,
        doc: &doc,
        options: ConversationViewOptions::default(),
    };

    let frame = h.frame(Vec::new());
    let copy_rect = find_text_rect(&frame.shapes, "Copy").expect("Copy button text rect");
    let lang_rect = find_text_rect(&frame.shapes, "rust").expect("language label rect");
    let code_rect = find_text_rect(&frame.shapes, "fn tide()").expect("code body rect");

    assert!(h.click(lang_rect.center()).output.actions.is_empty());
    assert!(h.click(code_rect.center()).output.actions.is_empty());
    assert!(
        h.click(pos2(copy_rect.center().x, copy_rect.min.y - 12.0))
            .output
            .actions
            .is_empty()
    );

    let clicked = h.click(copy_rect.center());
    assert_eq!(
        clicked.output.actions,
        vec![ConversationAction::CopyCode {
            block_id,
            text: code_text.to_owned(),
        }]
    );
}

#[test]
fn tool_run_pill_hit_test_does_not_bleed_outside_pill() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(405);
    let block_id = BlockId::new(11);
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: block_id,
            body: BlockBody::ToolRun(vec![ToolCall {
                name: "Read".to_owned(),
                argument: "src/lib.rs".to_owned(),
                preview: vec!["ok".to_owned()],
            }]),
        }],
        revision: 1,
        ..ConversationDocument::default()
    };
    let mut h = HitHarness {
        ctx: &ctx,
        size: Vec2::new(900.0, 500.0),
        view: &mut view,
        doc: &doc,
        options: ConversationViewOptions::default(),
    };

    let frame = h.frame(Vec::new());
    let pill_text = find_text_rect(&frame.shapes, "1 tool call").expect("pill text");
    let summary_text = find_text_rect(&frame.shapes, "Read").expect("summary name");

    assert!(
        h.click(pos2(summary_text.max.x + 40.0, pill_text.center().y))
            .output
            .actions
            .is_empty()
    );

    let open = h.click(pill_text.center());
    assert_eq!(
        open.output.actions,
        vec![ConversationAction::ToolRunToggled {
            block_id,
            expanded: true,
        }]
    );

    let after_open = h.frame(Vec::new());
    let arg_rect = find_text_rect(&after_open.shapes, "src/lib.rs").expect("expanded argument");
    assert!(h.click(arg_rect.center()).output.actions.is_empty());
}

#[test]
fn question_option_hit_test_separates_neighbors_and_gap() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(406);
    let block_id = BlockId::new(12);
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: block_id,
            body: BlockBody::Question(Question {
                title: "Choose strategy".to_owned(),
                prompt: Some("Pick one option.".to_owned()),
                options: vec![
                    QuestionOption {
                        label: "Alpha option".to_owned(),
                        description: None,
                        selected: false,
                    },
                    QuestionOption {
                        label: "Beta option".to_owned(),
                        description: None,
                        selected: true,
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
        }],
        revision: 1,
        ..ConversationDocument::default()
    };
    let mut h = HitHarness {
        ctx: &ctx,
        size: Vec2::new(900.0, 500.0),
        view: &mut view,
        doc: &doc,
        options: ConversationViewOptions::default(),
    };

    let frame = h.frame(Vec::new());
    let title_rect = find_text_rect(&frame.shapes, "Choose strategy").expect("title");
    let opt0_rect = find_text_rect(&frame.shapes, "Alpha option").expect("option 0");
    let opt1_rect = find_text_rect(&frame.shapes, "Beta option").expect("option 1");

    assert!(h.click(title_rect.center()).output.actions.is_empty());
    let gap_y = f32::midpoint(opt0_rect.center().y, opt1_rect.center().y);
    assert!(h.click(pos2(opt0_rect.center().x, gap_y)).output.actions.is_empty());

    assert_eq!(
        h.click(opt0_rect.center()).output.actions,
        vec![ConversationAction::QuestionOptionChosen {
            block_id,
            option_index: 0,
        }]
    );
    assert_eq!(
        h.click(opt1_rect.center()).output.actions,
        vec![ConversationAction::QuestionOptionChosen {
            block_id,
            option_index: 1,
        }]
    );
}

#[test]
fn embed_open_hit_test_is_scoped_to_open_control() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(407);
    let img_block = BlockId::new(13);
    let other_block = BlockId::new(14);
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![
            Block {
                id: img_block,
                body: BlockBody::Agent(vec![Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: AssetRef::new("harbour-chart.png"),
                    width: 640,
                    height: 240,
                    fallback: "Harbour tide chart".to_owned(),
                })]),
            },
            Block {
                id: other_block,
                body: BlockBody::Agent(vec![Node::Embed(Embed {
                    kind: EmbedKind::Other("archive".to_owned()),
                    asset: AssetRef::new("bundle.tar"),
                    width: 0,
                    height: 0,
                    fallback: "Release bundle".to_owned(),
                })]),
            },
        ],
        revision: 1,
        ..ConversationDocument::default()
    };
    let mut h = HitHarness {
        ctx: &ctx,
        size: Vec2::new(900.0, 600.0),
        view: &mut view,
        doc: &doc,
        options: ConversationViewOptions::default(),
    };

    let frame = h.frame(Vec::new());
    let body_rect = find_text_rect(&frame.shapes, "Harbour tide chart").expect("image fallback");
    let meta_rect = find_text_rect(&frame.shapes, "harbour-chart.png").expect("image meta");
    let other_label = find_text_rect(&frame.shapes, "Release bundle").expect("other fallback");
    assert!(h.click(body_rect.center()).output.actions.is_empty());
    assert!(h.click(meta_rect.center()).output.actions.is_empty());
    assert!(h.click(other_label.center()).output.actions.is_empty());

    let mut open_rects = Vec::new();
    for clipped in &frame.shapes {
        collect_exact_text_rects(&clipped.shape, "Open", &mut open_rects);
    }
    open_rects.sort_by(|a, b| a.min.y.total_cmp(&b.min.y));
    assert_eq!(open_rects.len(), 2);

    assert_eq!(
        h.click(open_rects[0].center()).output.actions,
        vec![ConversationAction::EmbedOpenRequested {
            block_id: img_block,
            asset: AssetRef::new("harbour-chart.png"),
        }]
    );
    assert_eq!(
        h.click(open_rects[1].center()).output.actions,
        vec![ConversationAction::EmbedOpenRequested {
            block_id: other_block,
            asset: AssetRef::new("bundle.tar"),
        }]
    );
}

#[test]
fn jump_to_live_hit_test_respects_edges_and_shadows_underlying_links() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(408);
    let blocks: Vec<Block> = (1..=35)
        .map(|i| Block {
            id: BlockId::new(i),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![linked(
                &format!("Wide clickable link row {i} spanning across the center of the reading column"),
                &format!("https://example.com/row/{i}"),
            )])]),
        })
        .collect();
    let doc = ConversationDocument {
        has_conversation_form: true,
        blocks,
        status: None,
        revision: 1,
        ..ConversationDocument::default()
    };
    let mut h = HitHarness {
        ctx: &ctx,
        size: Vec2::new(800.0, 360.0),
        view: &mut view,
        doc: &doc,
        options: ConversationViewOptions::default(),
    };

    let _ = h.frame(Vec::new());
    let _ = h.frame(Vec::new());
    let scroll_center = h.view.last_layout().scroll_rect.center();
    let _ = h.frame(vec![
        Event::PointerMoved(scroll_center),
        Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: Vec2::new(0.0, 260.0),
            phase: TouchPhase::Move,
            modifiers: Modifiers::NONE,
            source: MouseWheelSource::Trackpad,
        },
    ]);
    let scrolled = h.frame(Vec::new());
    assert!(!scrolled.output.is_at_bottom);
    let jump_rect = h.view.last_layout().jump_to_live_rect.expect("Jump to live pill");

    // Clicking 2 px outside the pill must not jump (even inside egui's default interact_radius).
    let _ = h.click(pos2(jump_rect.min.x - 2.0, jump_rect.center().y));
    assert!(!h.frame(Vec::new()).output.is_at_bottom);

    // Clicking inside Jump to live animates to bottom within 220 ms and does not activate any underlying link.
    let jump_click = h.click(jump_rect.center());
    assert!(jump_click.output.actions.is_empty());
    let mut settled = h.frame(Vec::new());
    for _ in 0..15 {
        if !h.view.is_scroll_animating() {
            break;
        }
        settled = h.frame(Vec::new());
    }
    assert!(settled.output.is_at_bottom);
}
