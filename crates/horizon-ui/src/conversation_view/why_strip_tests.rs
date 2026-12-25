use std::sync::Arc;

use egui::{Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2, pos2, vec2};
use horizon_conversation::{
    Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node, StatusLine, WhyAsk, WhyQuestion,
    WhyQuestionKind, WhySummary, derive_why_summary,
};

use crate::test_egui::{DiscardTextures, with_theme};
use crate::theme::{self, ResolvedTheme};

use super::why_strip::{
    StripEdgeKind, WHY_STRIP_HEIGHT, WhyStripInput, WhyStripPalette, WhyStripState, strip_height_for_body,
};
use super::{BlockAlign, ConversationView, ConversationViewOptions, ScrollToBlock};

fn test_ctx() -> Context {
    let ctx = Context::default();
    ctx.set_fonts(crate::app::bootstrap::configure_fonts());
    ctx
}

fn plain_inlines(text: &str) -> Vec<Inline> {
    vec![Inline {
        text: text.to_owned(),
        style: InlineStyle::NONE,
        link: None,
    }]
}

fn make_doc(blocks: Vec<Block>, revision: u64, status: Option<&str>) -> ConversationDocument {
    ConversationDocument {
        has_conversation_form: !blocks.is_empty(),
        blocks,
        status: status.map(|s| StatusLine { text: s.to_owned() }),
        revision,
        ..ConversationDocument::default()
    }
}

fn person(line: u64, text: &str) -> Block {
    Block {
        id: BlockId::new(line),
        body: BlockBody::Person(vec![Node::Paragraph(plain_inlines(text))]),
    }
}

fn agent(line: u64, text: &str) -> Block {
    Block {
        id: BlockId::new(line),
        body: BlockBody::Agent(vec![Node::Paragraph(plain_inlines(text))]),
    }
}

fn sample_doc_and_summary() -> (ConversationDocument, Arc<WhySummary>) {
    let mut blocks = Vec::new();
    for idx in 1..=20u64 {
        let base = idx * 10;
        let text = if idx == 20 {
            "yes".to_owned()
        } else {
            format!("Turn {idx}: inspect the Oslo tide table offset and verify harbour logs")
        };
        blocks.push(person(base, &text));
        let reply = if idx == 19 {
            "All checks passed. Should I apply the migration now?".to_owned()
        } else if idx == 20 {
            "Migration applied cleanly. Should I run the smoke suite next?".to_owned()
        } else {
            format!(
                "Turn {idx} answer: verified sensor readings across north and south piers.\n\
                 Every station matches expected values."
            )
        };
        blocks.push(agent(base + 5, &reply));
    }
    let doc = make_doc(blocks, 1, None);
    let summary = Arc::new(derive_why_summary(&doc, false));
    (doc, summary)
}

struct StripHarness {
    ctx: Context,
    time: f64,
    view: ConversationView,
    size: Vec2,
    zoom: f32,
    last_strip_has_focus: bool,
}

impl StripHarness {
    fn new(size: Vec2) -> Self {
        Self {
            ctx: test_ctx(),
            time: 1.0,
            view: ConversationView::new(77),
            size,
            zoom: 1.0,
            last_strip_has_focus: false,
        }
    }

    fn step(
        &mut self,
        doc: &ConversationDocument,
        summary: &Arc<WhySummary>,
        agent_active: bool,
        events: Vec<Event>,
        composer_has_focus: bool,
    ) -> (egui::FullOutput, Option<BlockId>, bool) {
        self.time += 0.016;
        let screen = Rect::from_min_size(Pos2::ZERO, self.size);
        let raw = RawInput {
            screen_rect: Some(screen),
            time: Some(self.time),
            events,
            ..RawInput::default()
        };
        let mut jumped = None;
        let mut consumed_escape = false;
        let mut strip_has_focus = false;
        let zoom = self.zoom;
        let out = self
            .ctx
            .run_ui(raw, |ui| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                    let body_rect = ui.available_rect_before_wrap();
                    let (list_rect, strip_rect_opt, pointer_in_sheet) = if summary.is_empty() {
                        self.view.why_strip_mut().reset_hidden();
                        (body_rect, None, false)
                    } else {
                        let strip_h = strip_height_for_body(zoom, body_rect.height());
                        let strip_rect = Rect::from_min_max(
                            body_rect.min,
                            pos2(body_rect.max.x, (body_rect.min.y + strip_h).min(body_rect.max.y)),
                        );
                        let input = WhyStripInput {
                            id_salt: 77,
                            strip_rect,
                            body_rect,
                            summary,
                            doc_revision: doc.revision,
                            stream_epoch: 0,
                            agent_active,
                            zoom,
                            is_focused: true,
                            interactive: true,
                            pointer_interactive: true,
                            composer_has_focus,
                        };
                        let out = self
                            .view
                            .why_strip_mut()
                            .show_strip(ui, &input, |id| doc.blocks.iter().any(|b| b.id == id));
                        consumed_escape = out.consumed_escape;
                        strip_has_focus = out.strip_has_focus;
                        let remainder = Rect::from_min_max(pos2(body_rect.min.x, strip_rect.max.y), body_rect.max);
                        (remainder, Some(strip_rect), out.pointer_in_sheet)
                    };

                    let opts = ConversationViewOptions {
                        zoom,
                        pointer_interactive: !pointer_in_sheet,
                        ..ConversationViewOptions::default()
                    };
                    let _ = ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(list_rect)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| self.view.show(ui, doc, opts),
                    );

                    if let Some(strip_rect) = strip_rect_opt {
                        let input = WhyStripInput {
                            id_salt: 77,
                            strip_rect,
                            body_rect,
                            summary,
                            doc_revision: doc.revision,
                            stream_epoch: 0,
                            agent_active,
                            zoom,
                            is_focused: true,
                            interactive: true,
                            pointer_interactive: true,
                            composer_has_focus,
                        };
                        let sheet_out = self.view.why_strip_mut().show_sheet(ui, &input);
                        if let Some(block_id) = sheet_out.jump_to_block {
                            jumped = Some(block_id);
                            if self.view.scroll_to_block(block_id, BlockAlign::TopInset) == ScrollToBlock::Scheduled {
                                self.view.why_strip_mut().close();
                            }
                        }
                    }
                });
            })
            .discard_textures();
        self.last_strip_has_focus = strip_has_focus;
        (out, jumped, consumed_escape)
    }

    fn click(
        &mut self,
        doc: &ConversationDocument,
        summary: &Arc<WhySummary>,
        agent_active: bool,
        pos: Pos2,
    ) -> (egui::FullOutput, Option<BlockId>) {
        let _ = self.step(
            doc,
            summary,
            agent_active,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            false,
        );
        let (out, jumped, _) = self.step(
            doc,
            summary,
            agent_active,
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
            false,
        );
        (out, jumped)
    }
}

fn collect_texts(output: &egui::FullOutput) -> Vec<String> {
    fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for clipped in &output.shapes {
        walk(&clipped.shape, &mut out);
    }
    out
}

#[test]
fn contrast_of_dim_label_and_quote_is_at_least_4_5_in_both_themes() {
    for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(resolved);
        let expected_quote_fill = theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.10);
        let expected_quote_border = theme::blend(theme::BORDER_SUBTLE(), theme::ACCENT(), 0.28);
        for edge in [StripEdgeKind::Asking, StripEdgeKind::Working, StripEdgeKind::Idle] {
            let p = WhyStripPalette::resolve(edge, resolved);
            assert_eq!(p.quote_box_fill, expected_quote_fill);
            assert_eq!(p.quote_box_border, expected_quote_border);
            let pairs = [
                ("dim_label on strip_fill", p.dim_label, p.strip_fill),
                ("dim_label on strip_hover_fill", p.dim_label, p.strip_hover_fill),
                ("dim_label on sheet_fill", p.dim_label, p.sheet_fill),
                ("quote_text on strip_fill", p.quote_text, p.strip_fill),
                ("quote_text on strip_hover_fill", p.quote_text, p.strip_hover_fill),
                ("quote_text on quote_box_fill", p.quote_text, p.quote_box_fill),
                ("quote_text on sheet_fill", p.quote_text, p.sheet_fill),
                ("soft_text on strip_fill", p.soft_text, p.strip_fill),
                ("soft_text on sheet_fill", p.soft_text, p.sheet_fill),
                ("accent on strip_fill", p.accent, p.strip_fill),
                ("accent on sheet_fill", p.accent, p.sheet_fill),
            ];
            for (label, fg, bg) in pairs {
                let ratio = theme::contrast_ratio(fg, bg);
                assert!(
                    ratio >= 4.5,
                    "{resolved:?} {edge:?}: {label} contrast {ratio:.2}:1 is below 4.5:1 (fg={fg:?}, bg={bg:?})"
                );
            }
        }
    }
}

#[test]
fn sheet_quote_box_spans_the_full_sheet_for_short_reply() {
    let (doc, summary) = sample_doc_and_summary();
    assert_eq!(summary.newest().expect("newest").text, "yes");
    for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(resolved);
        for (width, expected_col) in [
            (476.0_f32, 449.0_f32),
            (820.0, 793.0),
            (1600.0, 1573.0),
            (3400.0, 3373.0),
        ] {
            let mut h = StripHarness::new(vec2(width, 520.0));
            let _ = h.step(&doc, &summary, false, Vec::new(), false);
            let strip_center = h.view.why_strip().last_strip_rect().expect("strip").center();
            let _ = h.click(&doc, &summary, false, strip_center);
            assert!(h.view.why_strip().is_open());

            let quote_rect = h.view.why_strip().last_quote_box_rect().expect("quote box rect");
            let earlier_rect = h.view.why_strip().last_earlier_rows()[0].1;
            assert!(
                (quote_rect.width() - expected_col).abs() <= 0.5,
                "{resolved:?} width={width}: expected quote box width {expected_col}, got {}",
                quote_rect.width()
            );
            assert!(
                (quote_rect.width() - earlier_rect.width()).abs() <= 0.5,
                "{resolved:?} width={width}: quote box width ({}) must match earlier row width ({})",
                quote_rect.width(),
                earlier_rect.width()
            );
        }
    }
}

#[test]
fn strip_row_height_scales_and_no_person_message_gives_no_row() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let empty_doc = make_doc(vec![agent(1, "Waiting for instructions?")], 1, None);
    let empty_summary = Arc::new(derive_why_summary(&empty_doc, false));
    let mut h = StripHarness::new(vec2(760.0, 500.0));
    let _ = h.step(&empty_doc, &empty_summary, false, Vec::new(), false);
    assert_eq!(h.view.why_strip().last_strip_rect(), None);
    assert!((h.view.last_scroll_rect().min.y - 0.0).abs() <= 0.5);

    let (doc, summary) = sample_doc_and_summary();
    for zoom in [1.0_f32, 1.5, 0.75] {
        h.zoom = zoom;
        let _ = h.step(&doc, &summary, false, Vec::new(), false);
        let strip = h.view.why_strip().last_strip_rect().expect("strip rect");
        let expected_h = WHY_STRIP_HEIGHT * zoom;
        assert!(
            (strip.height() - expected_h).abs() <= 0.01,
            "zoom {zoom}: expected height {expected_h}, got {}",
            strip.height()
        );
        assert!(
            (h.view.last_scroll_rect().min.y - expected_h).abs() <= 0.5,
            "list rect must start directly below strip"
        );
    }
}

#[test]
fn narrow_300pt_panel_elides_without_overlapping_chevron() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let long_ask = "Investigate why the harbour sensor calibration drifts during spring tides across every pier";
    let long_q = "Should I reset every calibration table before running the full replay suite?";

    for with_asked in [false, true] {
        let mut blocks = vec![person(10, long_ask)];
        if with_asked {
            blocks.push(agent(20, long_q));
        } else {
            blocks.push(agent(20, "Calibration tables checked."));
        }
        let doc = make_doc(blocks, 1, None);
        let summary = Arc::new(derive_why_summary(&doc, false));

        let mut h = StripHarness::new(vec2(300.0, 400.0));
        let _ = h.step(&doc, &summary, false, Vec::new(), false);

        let why = h.view.why_strip();
        let chevron = why.last_chevron_rect().expect("chevron rect");
        let left = why.last_left_text_rect().expect("left text rect");
        assert!(why.last_left_elided(), "long text must elide at 300 pt");
        assert!(
            left.max.x <= chevron.min.x - 1.0,
            "left text ({left:?}) must not overlap chevron ({chevron:?})"
        );
        if with_asked {
            let right = why.last_right_text_rect().expect("Asked you rect");
            assert!(
                left.max.x <= right.min.x + 0.5,
                "left text ({left:?}) must not overlap Asked you ({right:?})"
            );
            assert!(
                right.max.x <= chevron.min.x - 1.0,
                "Asked you ({right:?}) must not overlap chevron ({chevron:?})"
            );
        }
    }
}

#[test]
fn open_and_close_by_click_escape_and_outside_click() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let (doc, summary) = sample_doc_and_summary();
    let mut h = StripHarness::new(vec2(760.0, 520.0));
    let _ = h.step(&doc, &summary, false, Vec::new(), false);
    assert!(!h.view.why_strip().is_open());

    let strip_center = h.view.why_strip().last_strip_rect().expect("strip").center();
    let list_rect_closed = h.view.last_scroll_rect();

    // 1. Click opens sheet without pushing the scrolled list.
    let (open_out, _) = h.click(&doc, &summary, false, strip_center);
    assert!(h.view.why_strip().is_open());
    assert_eq!(
        h.view.last_scroll_rect(),
        list_rect_closed,
        "opening sheet must lie over the conversation without pushing the list"
    );
    let sheet_rect = h.view.why_strip().last_sheet_rect().expect("sheet rect");
    assert!(
        sheet_rect.height() <= 520.0 * 0.60 + 1.0,
        "sheet height must not exceed 60% of body height"
    );
    let texts = collect_texts(&open_out);
    assert!(texts.iter().any(|t| t == "EARLIER IN THIS SESSION"));
    assert!(texts.iter().any(|t| t == "Go to the message"));

    // 2. Second click on strip closes sheet.
    let _ = h.click(&doc, &summary, false, strip_center);
    assert!(!h.view.why_strip().is_open());

    // 3. Reopen and close with Escape.
    let _ = h.click(&doc, &summary, false, strip_center);
    assert!(h.view.why_strip().is_open());
    let (_, _, consumed_esc) = h.step(
        &doc,
        &summary,
        false,
        vec![Event::Key {
            key: Key::Escape,
            physical_key: Some(Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
        false,
    );
    assert!(consumed_esc, "Escape must be consumed by open sheet");
    assert!(!h.view.why_strip().is_open());

    // 4. Reopen and close by clicking outside strip and sheet.
    let _ = h.click(&doc, &summary, false, strip_center);
    assert!(h.view.why_strip().is_open());
    let outside_pos = pos2(380.0, 500.0);
    assert!(
        !h.view
            .why_strip()
            .last_sheet_rect()
            .expect("sheet")
            .contains(outside_pos)
    );
    let _ = h.click(&doc, &summary, false, outside_pos);
    assert!(!h.view.why_strip().is_open());
}

#[test]
fn jump_calls_scroll_to_block_with_right_block_id() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let (doc, summary) = sample_doc_and_summary();
    let mut h = StripHarness::new(vec2(760.0, 480.0));
    let _ = h.step(&doc, &summary, false, Vec::new(), false);
    let _ = h.step(&doc, &summary, false, Vec::new(), false);

    // Open sheet and click an earlier message (turn 15, block id 150).
    let strip_center = h.view.why_strip().last_strip_rect().expect("strip").center();
    let _ = h.click(&doc, &summary, false, strip_center);
    assert!(h.view.why_strip().is_open());

    let earlier_rows = h.view.why_strip().last_earlier_rows().to_vec();
    assert_eq!(earlier_rows.len(), 8);
    let (target_block, target_rect, loaded) = earlier_rows[4];
    assert!(loaded);
    assert_eq!(target_block, summary.earlier()[4].block);

    let (_, jumped) = h.click(&doc, &summary, false, target_rect.center());
    assert_eq!(jumped, Some(target_block));
    assert!(!h.view.why_strip().is_open(), "jumping closes the sheet");
    let _ = h.step(&doc, &summary, false, Vec::new(), false);
    assert!(!h.view.is_following_tail());

    // Open again and click "Go to the message" (newest block, id 200).
    let _ = h.click(&doc, &summary, false, strip_center);
    let go_rect = h.view.why_strip().last_go_to_message_rect().expect("Go to the message");
    let (_, jumped_newest) = h.click(&doc, &summary, false, go_rect.center());
    assert_eq!(jumped_newest, Some(summary.newest().expect("newest").block));
    assert!(!h.view.why_strip().is_open());
}

#[test]
fn not_loaded_block_shows_no_link_and_does_nothing_on_click() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let (doc, _) = sample_doc_and_summary();
    // Build a summary whose newest and earlier blocks are NOT present in `doc`.
    let not_loaded_summary = Arc::new(WhySummary {
        asks: vec![
            WhyAsk {
                block: BlockId::new(999_001),
                text: "Unloaded newest ask".to_owned(),
                answers: None,
            },
            WhyAsk {
                block: BlockId::new(999_002),
                text: "Unloaded earlier ask".to_owned(),
                answers: None,
            },
        ],
        asked: Some(WhyQuestion {
            text: "Still waiting?".to_owned(),
            kind: WhyQuestionKind::AgentMessage,
        }),
        lane: None,
    });

    let mut h = StripHarness::new(vec2(760.0, 480.0));
    let _ = h.step(&doc, &not_loaded_summary, false, Vec::new(), false);
    let strip_center = h.view.why_strip().last_strip_rect().expect("strip").center();
    let (open_out, _) = h.click(&doc, &not_loaded_summary, false, strip_center);
    assert!(h.view.why_strip().is_open());

    let texts = collect_texts(&open_out);
    assert!(
        !texts.iter().any(|t| t == "Go to the message"),
        "NotLoaded newest message must not show 'Go to the message' link"
    );
    assert_eq!(h.view.why_strip().last_go_to_message_rect(), None);
    let rows = h.view.why_strip().last_earlier_rows().to_vec();
    assert_eq!(rows.len(), 1);
    assert!(!rows[0].2, "earlier row must be marked NotLoaded");
    assert!(
        !texts.iter().any(|t| t == "Go"),
        "NotLoaded earlier row must not render jump link"
    );

    let scroll_before = h.view.scroll_offset_y();
    let (_, jumped) = h.click(&doc, &not_loaded_summary, false, rows[0].1.center());
    assert_eq!(jumped, None, "clicking NotLoaded row must do nothing");
    assert!(h.view.why_strip().is_open(), "clicking NotLoaded row keeps sheet open");
    assert_eq!(h.view.scroll_offset_y(), scroll_before);
}

#[test]
fn both_themes_render_and_hover_or_idle_frames_do_zero_layout_work() {
    let (doc, summary) = sample_doc_and_summary();
    for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(resolved);
        let mut h = StripHarness::new(vec2(760.0, 500.0));
        let (closed_out, _, _) = h.step(&doc, &summary, false, Vec::new(), false);
        assert!(!closed_out.shapes.is_empty());
        let strip_builds_after_first = h.view.why_strip().strip_layout_rebuilds();
        assert_eq!(strip_builds_after_first, 1);

        // Idle and hover frames rebuild zero text layouts.
        let strip_center = h.view.why_strip().last_strip_rect().expect("strip").center();
        for _ in 0..5 {
            let _ = h.step(&doc, &summary, false, vec![Event::PointerMoved(strip_center)], false);
            let _ = h.step(&doc, &summary, false, Vec::new(), false);
        }
        assert_eq!(
            h.view.why_strip().strip_layout_rebuilds(),
            strip_builds_after_first,
            "idle and hover frames must not rebuild strip text layouts"
        );

        // Open sheet: builds sheet layout once, then steady frames do zero layout work.
        let (open_out, _) = h.click(&doc, &summary, false, strip_center);
        assert!(!open_out.shapes.is_empty());
        assert!(h.view.why_strip().is_open());
        let sheet_builds = h.view.why_strip().sheet_layout_rebuilds();
        assert_eq!(sheet_builds, 1);
        for _ in 0..5 {
            let _ = h.step(&doc, &summary, false, Vec::new(), false);
        }
        assert_eq!(h.view.why_strip().strip_layout_rebuilds(), strip_builds_after_first);
        assert_eq!(h.view.why_strip().sheet_layout_rebuilds(), sheet_builds);
    }
}

#[test]
fn remote_summary_cache_reuses_arc_until_revision_or_epoch_changes() {
    let mut state = WhyStripState::default();
    let (mut doc, _) = sample_doc_and_summary();

    let first = state.resolve_remote_summary("node-a", "panel-1", 1, &doc, None, false);
    let second = state.resolve_remote_summary("node-a", "panel-1", 1, &doc, None, false);
    let [first, second] = [first, second].map(|summary| summary.expect("summary"));
    assert!(Arc::ptr_eq(&first, &second), "steady frame must reuse cached Arc");

    doc.revision = 2;
    let third = state.resolve_remote_summary("node-a", "panel-1", 1, &doc, None, false);
    let third = third.expect("summary");
    assert!(!Arc::ptr_eq(&second, &third), "revision change must recompute");

    let fourth = state.resolve_remote_summary("node-a", "panel-1", 2, &doc, None, false);
    let fourth = fourth.expect("summary");
    assert!(!Arc::ptr_eq(&third, &fourth), "stream_epoch change must recompute");

    // A page that joins above the tail keeps the revision. The tail has a message, so the page adds nothing.
    let mut joined = doc.clone();
    let newest = joined
        .blocks
        .iter()
        .rposition(|block| matches!(block.body, BlockBody::Person(_)));
    doc.blocks.drain(..newest.expect("message"));
    let tail_only = state.resolve_remote_summary("node-a", "panel-1", 2, &doc, None, false);
    let with_page = state.resolve_remote_summary("node-a", "panel-1", 2, &doc, Some(&joined), false);
    assert_eq!(with_page, tail_only, "the tail wins over the pages above it");

    // Without a message in the tail, the page brings it, and takes it away again.
    doc.blocks.clear();
    (doc.revision, joined.revision) = (3, 3);
    let from_page = state.resolve_remote_summary("node-a", "panel-1", 2, &doc, Some(&joined), false);
    assert_eq!(from_page.expect("summary").newest(), fourth.newest());
    let released = state.resolve_remote_summary("node-a", "panel-1", 2, &doc, None, false);
    assert!(released.is_none(), "a released page must recompute");
}

#[test]
fn remote_summary_is_empty_after_a_clear_and_unknown_after_a_compaction() {
    let divider = |id, label: &str| Block {
        id: BlockId(id),
        body: BlockBody::Divider(label.to_owned()),
    };
    let mut state = WhyStripState::default();
    let (mut tail, _) = sample_doc_and_summary();
    tail.blocks.retain(|block| !matches!(block.body, BlockBody::Person(_)));
    let mut resolve = |tail: &ConversationDocument, joined: Option<&ConversationDocument>| {
        let summary = state.resolve_remote_summary("node-a", "panel-1", 1, tail, joined, false);
        summary.map(|summary| summary.is_empty())
    };
    assert_eq!(resolve(&tail, None), None, "the message can be above the tail");

    let mut compacted = tail.clone();
    compacted.revision += 1;
    compacted.blocks.insert(0, divider(0, "Conversation compacted"));
    assert_eq!(resolve(&compacted, None), None, "a compaction keeps the session");

    let mut cleared = tail.clone();
    cleared.revision += 2;
    cleared.blocks.insert(0, divider(0, "Conversation cleared"));
    assert_eq!(resolve(&cleared, None), Some(true));
    assert_eq!(resolve(&cleared, None), Some(true), "the cache keeps the answer");
    // The page keeps the revision of the tail.
    tail.revision = cleared.revision + 1;
    cleared.revision = tail.revision;
    assert_eq!(resolve(&tail, None), None);
    assert_eq!(resolve(&tail, Some(&cleared)), Some(true), "a divider in a page");
}

#[test]
fn keyboard_enter_and_space_toggle_when_focused_unless_composer_has_focus() {
    let (doc, summary) = sample_doc_and_summary();
    let mut h = StripHarness::new(vec2(760.0, 480.0));
    let _ = h.step(&doc, &summary, false, Vec::new(), false);

    // Move focus to the strip with Tab.
    let _ = h.step(
        &doc,
        &summary,
        false,
        vec![Event::Key {
            key: Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
        false,
    );
    assert!(h.last_strip_has_focus, "Tab should focus the why strip");

    // Enter toggles open when composer is not focused.
    let _ = h.step(
        &doc,
        &summary,
        false,
        vec![Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
        false,
    );
    assert!(h.view.why_strip().is_open(), "Enter should open focused strip");

    // Space does NOT toggle when composer has focus (C8).
    let _ = h.step(
        &doc,
        &summary,
        false,
        vec![Event::Key {
            key: Key::Space,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
        true,
    );
    assert!(
        h.view.why_strip().is_open(),
        "composer focus must block keyboard activation on the strip"
    );

    // Space closes when composer does not have focus.
    let _ = h.step(
        &doc,
        &summary,
        false,
        vec![Event::Key {
            key: Key::Space,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
        false,
    );
    assert!(!h.view.why_strip().is_open(), "Space should close focused strip");
}
