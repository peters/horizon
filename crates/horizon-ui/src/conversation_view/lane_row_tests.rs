//! Deterministic widget, typography, cache, selection, and scroll-anchor tests
//! for quiet trailing lane rows in the conversation message list.

use std::time::Duration;

use egui::epaint::{ClippedShape, Shape};
use egui::{Context, FontFamily, Pos2, RawInput, Rect, Vec2, pos2};
use horizon_conversation::{
    Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, LaneState, ListItem, Node, parse_lane_line,
};
use horizon_core::Attention;

use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::{self, ResolvedTheme};
use crate::typeface::Weight;

use super::super::anchor_tests::{
    SteppedClock, assert_exact_y, assert_idle_zero_repaints, capture_default, find_text_rect, find_text_y, make_doc,
    make_uniform_blocks, marker, pick_visible_marker,
};
use super::super::cache::STYLE_FLAG_LANE_ROWS;
use super::super::style::{ConversationMetrics, muted_text};
use super::super::tests::{plain, test_ctx};
use super::super::virtual_list::VirtualListState;
use super::super::{BlockAlign, ConversationView, ConversationViewOptions, ScrollToBlock, block_layout_cache_key};
use super::{
    PART_GAP_EM, SLUG_SIZE_EM, STATE_AND_DETAIL_SIZE_EM, build_lane_row_job, detail_color, lane_row_parse_count,
    reset_lane_row_parse_count, state_word_color,
};

const FIVE_STATE_FIXTURES: [(&str, LaneState); 5] = [
    (
        "[lane buoy-parser] working | title: Autumn tide fix | plan: read; edit; test | next: run tide-pool suite",
        LaneState::Working,
    ),
    (
        "[lane buoy-parser] needs_you | title: Autumn tide fix | waits: approve north pier offset before merge",
        LaneState::NeedsYou,
    ),
    (
        "[lane buoy-parser] waits | waits: harbour telemetry feed from station four",
        LaneState::Waits,
    ),
    (
        "[lane buoy-parser] parked | next: ignored | waits: paused until next tide window",
        LaneState::Parked,
    ),
    (
        "[lane buoy-parser] done | title: Autumn tide fix | 1 done | 2 done | 3 done",
        LaneState::Done,
    ),
];

fn cached_galley_text(view: &ConversationView, block_id: u64, galley_idx: usize) -> String {
    view.cached_block_galleys(BlockId::new(block_id))
        .expect("cached block")
        .galleys[galley_idx]
        .galley
        .job
        .text
        .clone()
}

fn opts_with(lane_rows: bool) -> ConversationViewOptions {
    ConversationViewOptions {
        lane_rows,
        ..ConversationViewOptions::default()
    }
}

fn primary_button(pos: Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

fn agent_para_block(id: u64, paragraphs: &[&str]) -> Block {
    Block {
        id: BlockId::new(id),
        body: BlockBody::Agent(
            paragraphs
                .iter()
                .map(|text| Node::Paragraph(vec![plain(text)]))
                .collect(),
        ),
    }
}

fn collect_shapes<'a>(shapes: &'a [ClippedShape], out: &mut Vec<&'a Shape>) {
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

fn find_text_shape<'a>(shapes: &'a [ClippedShape], needle: &str) -> Option<&'a egui::epaint::TextShape> {
    let mut flat = Vec::new();
    collect_shapes(shapes, &mut flat);
    flat.into_iter().find_map(|shape| match shape {
        Shape::Text(text) if text.galley.job.text.contains(needle) => Some(text),
        _ => None,
    })
}

fn assert_contrast(fg: egui::Color32, bg: egui::Color32, label: &str) {
    let ratio = theme::contrast_ratio(fg, bg);
    assert!(ratio >= 4.5, "{label} contrast {ratio:.2}:1 < 4.5");
}

fn assert_no_visible_chrome(shapes: &[ClippedShape], panel_rect: Rect, row_rect: Rect, width: f32) {
    let mut flat = Vec::new();
    collect_shapes(shapes, &mut flat);
    for shape in flat {
        match shape {
            Shape::Rect(rect_shape) => {
                let is_visible = rect_shape.fill != egui::Color32::TRANSPARENT
                    || (rect_shape.stroke.width > 0.0 && rect_shape.stroke.color != egui::Color32::TRANSPARENT);
                let is_full_panel_bg = (rect_shape.rect.width() - panel_rect.width()).abs() < 4.0
                    && (rect_shape.rect.height() - panel_rect.height()).abs() < 4.0;
                if is_visible && !is_full_panel_bg {
                    assert!(
                        !rect_shape.rect.intersects(row_rect),
                        "width={width}: unexpected rect chrome {:?} intersecting {:?}",
                        rect_shape.rect,
                        row_rect
                    );
                }
            }
            Shape::Circle(circle) => {
                let r = Rect::from_center_size(circle.center, Vec2::splat(circle.radius * 2.0));
                assert!(!r.intersects(row_rect), "width={width}: circle chrome {r:?}");
            }
            Shape::LineSegment { points, .. } => {
                let r = Rect::from_two_pos(points[0], points[1]).expand(1.0);
                assert!(!r.intersects(row_rect), "width={width}: line chrome {r:?}");
            }
            _ => {}
        }
    }
}

fn run_events_frame(
    ctx: &Context,
    clock: &mut SteppedClock,
    size: Vec2,
    events: Vec<egui::Event>,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    options: ConversationViewOptions,
) -> (egui::FullOutput, super::super::ConversationViewOutput) {
    let mut view_out = super::super::ConversationViewOutput::default();
    let full = ctx
        .run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                time: Some(clock.next_time()),
                predicted_dt: 1.0 / 60.0,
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
fn lane_row_galley_text_matches_row_text_byte_for_byte_for_all_five_states() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();

    let blocks: Vec<Block> = FIVE_STATE_FIXTURES
        .iter()
        .enumerate()
        .map(|(idx, &(raw, _))| {
            agent_para_block(
                u64::try_from(idx + 1).expect("index fits u64"),
                &[&format!("Turn {idx} prose."), raw],
            )
        })
        .collect();
    let doc = make_doc(blocks, 1);
    let mut view = ConversationView::new(4101);
    let cap = capture_default(
        &ctx,
        &mut clock,
        Vec2::new(740.0, 900.0),
        &mut view,
        &doc,
        ConversationViewOptions::default(),
    );

    for (idx, &(raw, expected_state)) in FIVE_STATE_FIXTURES.iter().enumerate() {
        let parsed = parse_lane_line(raw).expect("fixture lane line parses");
        assert_eq!(parsed.state, expected_state);
        let expected_text = parsed.row_text();

        let block_id = BlockId::new(u64::try_from(idx + 1).expect("index fits u64"));
        let cached = view.cached_block_galleys(block_id).expect("cached block layout");
        assert_eq!(
            cached.galleys.len(),
            2,
            "prose + lane row galleys for {expected_state:?}"
        );
        let galley = &cached.galleys[1].galley;
        assert_eq!(
            galley.job.text.as_bytes(),
            expected_text.as_bytes(),
            "galley text must match row_text() byte for byte for {expected_state:?}"
        );
        assert!(
            find_text_shape(&cap.shapes, &expected_text).is_some(),
            "painted frame must contain drawn lane row {expected_text:?}"
        );
        assert!(
            find_text_shape(&cap.shapes, "[lane ").is_none(),
            "raw lane syntax must not be painted when lane_rows is enabled"
        );
    }

    // Verify states without detail (working without next, needs_you without waits, waits without waits).
    let no_detail_cases = [
        "[lane buoy-parser] working",
        "[lane buoy-parser] needs_you",
        "[lane buoy-parser] waits",
        "[lane buoy-parser] parked",
        "[lane buoy-parser] done",
    ];
    let metrics = ConversationMetrics::for_view(740.0, 1.0, ResolvedTheme::Dark);
    for raw in no_detail_cases {
        let line = parse_lane_line(raw).expect("valid minimal lane line");
        let job = build_lane_row_job(&line, metrics.column_width, &metrics);
        assert_eq!(job.text.as_bytes(), line.row_text().as_bytes());
        assert_eq!(job.sections.len(), 3, "word + space + slug without detail");
    }
}

#[test]
fn lane_row_colours_match_shared_table_and_pass_contrast_in_both_themes() {
    for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(resolved);
        let metrics = ConversationMetrics::for_view(740.0, 1.0, resolved);
        let panel_bg = theme::PANEL_BG();

        let expected_words = [
            (
                LaneState::Working,
                theme::attention_word_color_for(resolved, Attention::Working),
                theme::FG_SOFT(),
            ),
            (
                LaneState::NeedsYou,
                theme::attention_word_color_for(resolved, Attention::NeedsYou),
                theme::FG(),
            ),
            (LaneState::Waits, theme::FG_SOFT(), theme::FG_SOFT()),
            (LaneState::Parked, theme::FG_SOFT(), theme::FG_SOFT()),
            (
                LaneState::Done,
                theme::attention_word_color_for(resolved, Attention::Done),
                theme::FG_SOFT(),
            ),
        ];

        for &(raw, state) in &FIVE_STATE_FIXTURES {
            let line = parse_lane_line(raw).expect("fixture parses");
            let job = build_lane_row_job(&line, metrics.column_width, &metrics);
            let (_, expected_word_col, expected_detail_col) = expected_words
                .iter()
                .copied()
                .find(|(s, _, _)| *s == state)
                .expect("state table entry");

            assert_eq!(state_word_color(state, resolved), expected_word_col);
            assert_eq!(detail_color(state), expected_detail_col);

            // Section 0: state word (UI face, Weight::Medium, state word colour).
            let word_sec = &job.sections[0];
            assert_eq!(word_sec.format.font_id.family, FontFamily::Proportional);
            assert_eq!(word_sec.format.coords, Weight::Medium.coords());
            assert_eq!(word_sec.format.color, expected_word_col);
            assert_contrast(word_sec.format.color, panel_bg, &format!("{resolved:?} {state:?} word"));

            // Section 1: single space carrying the 0.5 em extra letter spacing.
            let sep_sec = &job.sections[1];
            let sep_range = usize::from(sep_sec.byte_range.start)..usize::from(sep_sec.byte_range.end);
            assert_eq!(&job.text[sep_range], " ");
            assert!((sep_sec.format.extra_letter_spacing - PART_GAP_EM * metrics.body_size).abs() < 1e-4);

            // Section 2: slug (monospace face, Regular, muted_text).
            let slug_sec = &job.sections[2];
            assert_eq!(slug_sec.format.font_id.family, FontFamily::Monospace);
            assert_eq!(slug_sec.format.coords, Weight::Regular.coords());
            assert_eq!(slug_sec.format.color, muted_text(resolved));
            assert_contrast(slug_sec.format.color, panel_bg, &format!("{resolved:?} {state:?} slug"));

            if line.row_detail().is_some() {
                assert_eq!(job.sections.len(), 5);
                let detail_sec = &job.sections[4];
                assert_eq!(detail_sec.format.font_id.family, FontFamily::Proportional);
                assert_eq!(detail_sec.format.coords, Weight::Regular.coords());
                assert_eq!(detail_sec.format.color, expected_detail_col);
                assert_contrast(
                    detail_sec.format.color,
                    panel_bg,
                    &format!("{resolved:?} {state:?} detail"),
                );
            } else {
                assert_eq!(job.sections.len(), 3);
            }
        }
    }
}

#[test]
fn lane_row_sizes_scale_with_body_size_at_476_740_and_936_pt() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let line = parse_lane_line(FIVE_STATE_FIXTURES[0].0).expect("fixture parses");

    for (view_width, expected_body) in [(476.0_f32, 15.0_f32), (740.0, 17.0), (936.0, 18.0)] {
        for zoom in [1.0_f32, 1.25] {
            let metrics = ConversationMetrics::for_view(view_width, zoom, ResolvedTheme::Dark);
            if (zoom - 1.0).abs() < f32::EPSILON {
                assert_eq!(metrics.body_size, expected_body, "width={view_width}");
            }
            let job = build_lane_row_job(&line, metrics.column_width, &metrics);
            assert_eq!(job.wrap.max_width, metrics.column_width);
            assert_eq!(job.wrap.overflow_character, None);
            assert!(!job.wrap.break_anywhere);

            let word_size = job.sections[0].format.font_id.size;
            let slug_size = job.sections[2].format.font_id.size;
            let detail_size = job.sections[4].format.font_id.size;
            assert!((word_size - STATE_AND_DETAIL_SIZE_EM * metrics.body_size).abs() < 1e-4);
            assert!((slug_size - SLUG_SIZE_EM * metrics.body_size).abs() < 1e-4);
            assert!((detail_size - STATE_AND_DETAIL_SIZE_EM * metrics.body_size).abs() < 1e-4);
            for section in &job.sections {
                assert_eq!(section.format.line_height, Some(metrics.body_line_height));
            }
        }
    }
}

#[test]
fn lane_row_aligns_to_column_left_has_no_chrome_and_wraps_long_waits_text() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();

    let long_waits = "[lane buoy-parser] needs_you | waits: waiting for harbour team sign-off on the autumn daylight offset table across north pier, south pier, west channel, and inner basin before merging the final release";
    let parsed = parse_lane_line(long_waits).expect("long waits parses");
    let doc = make_doc(
        vec![agent_para_block(
            1,
            &[
                "Completed local table checks across all four harbour stations.",
                long_waits,
            ],
        )],
        1,
    );

    for width in [476.0_f32, 740.0, 936.0] {
        let mut view = ConversationView::new(4102);
        let cap = capture_default(
            &ctx,
            &mut clock,
            Vec2::new(width, 600.0),
            &mut view,
            &doc,
            ConversationViewOptions::default(),
        );
        let col_rect = view.last_layout().column_rect.expect("column rect");
        let text_shape = find_text_shape(&cap.shapes, &parsed.row_text()).expect("painted lane row");
        let row_rect = text_shape.galley.rect.translate(text_shape.pos.to_vec2());
        assert!(
            (row_rect.min.x - col_rect.min.x).abs() <= 0.5,
            "width={width}: left edge mismatch"
        );
        assert!(
            text_shape.galley.size().x <= col_rect.width() + 0.5,
            "width={width}: exceeded column"
        );
        assert!(text_shape.galley.rows.len() >= 2, "width={width}: long waits must wrap");
        assert!(
            !text_shape.galley.job.text.contains('…'),
            "width={width}: must not elide"
        );
        assert!(
            text_shape.galley.rows[1].pos.x.abs() <= 0.5,
            "width={width}: wrap left edge"
        );
        assert_no_visible_chrome(
            &cap.shapes,
            Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 600.0)),
            row_rect,
            width,
        );
    }
}

#[test]
fn non_lane_paragraphs_and_unparsed_lane_prefix_match_main_galley() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();

    // Paragraph starting with `[lane ` that does not parse (invalid state + link).
    let unparsed_inlines = vec![
        plain("[lane buoy-parser] blocked see "),
        Inline {
            text: "status page".to_owned(),
            style: InlineStyle::NONE,
            link: Some("https://example.com/status".to_owned()),
        },
    ];
    let doc_unparsed = make_doc(
        vec![Block {
            id: BlockId::new(10),
            body: BlockBody::Agent(vec![Node::Paragraph(unparsed_inlines)]),
        }],
        1,
    );
    let mut view_on = ConversationView::new(4103);
    let mut view_off = ConversationView::new(4104);
    let opts_on = opts_with(true);
    let opts_off = opts_with(false);
    let size = Vec2::new(740.0, 500.0);
    let _ = capture_default(&ctx, &mut clock, size, &mut view_on, &doc_unparsed, opts_on);
    let _ = capture_default(&ctx, &mut clock, size, &mut view_off, &doc_unparsed, opts_off);

    let g_on = &view_on.cached_block_galleys(BlockId::new(10)).expect("on").galleys[0];
    let g_off = &view_off.cached_block_galleys(BlockId::new(10)).expect("off").galleys[0];
    assert_eq!(g_on.galley.job.text, g_off.galley.job.text);
    assert_eq!(g_on.galley.size(), g_off.galley.size());
    assert_eq!(g_on.links_slice(), g_off.links_slice());

    // Middle paragraph, before list, before code, same-paragraph sentence + lane, person block,
    // list item, and quote all stay raw text, while a trailing pair of valid lane lines renders both.
    let raw_lane = "[lane buoy-parser] working | next: run tests";
    let mixed_doc = make_doc(
        vec![
            Block {
                id: BlockId::new(1),
                body: BlockBody::Person(vec![Node::Paragraph(vec![plain(raw_lane)])]),
            },
            Block {
                id: BlockId::new(2),
                body: BlockBody::Agent(vec![
                    Node::Paragraph(vec![plain(raw_lane)]),
                    Node::Paragraph(vec![plain("Explained the lane format above.")]),
                ]),
            },
            Block {
                id: BlockId::new(3),
                body: BlockBody::Agent(vec![
                    Node::Paragraph(vec![plain(raw_lane)]),
                    Node::List {
                        ordered: false,
                        start: 1,
                        items: vec![ListItem {
                            task: None,
                            nodes: vec![Node::Paragraph(vec![plain(raw_lane)])],
                        }],
                    },
                ]),
            },
            Block {
                id: BlockId::new(4),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&format!(
                    "Checked all offsets.\n{raw_lane}"
                ))])]),
            },
            Block {
                id: BlockId::new(5),
                body: BlockBody::Agent(vec![
                    Node::Paragraph(vec![plain("Two trailing rows:")]),
                    Node::Paragraph(vec![plain("[lane north-pier] done")]),
                    Node::Paragraph(vec![plain("[lane south-pier] parked")]),
                ]),
            },
        ],
        1,
    );
    let mut mixed_view = ConversationView::new(4105);
    let _ = capture_default(
        &ctx,
        &mut clock,
        Vec2::new(740.0, 900.0),
        &mut mixed_view,
        &mixed_doc,
        opts_on,
    );

    assert_eq!(cached_galley_text(&mixed_view, 1, 0), raw_lane);
    assert_eq!(cached_galley_text(&mixed_view, 2, 0), raw_lane);
    assert_eq!(cached_galley_text(&mixed_view, 3, 0), raw_lane);
    assert!(cached_galley_text(&mixed_view, 4, 0).contains(raw_lane));
    assert_eq!(cached_galley_text(&mixed_view, 5, 1), "Done north-pier");
    assert_eq!(cached_galley_text(&mixed_view, 5, 2), "Parked south-pier");
}

#[test]
fn lane_rows_flag_off_matches_raw_paragraph_rects_heights_and_keys() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();

    let metrics = ConversationMetrics::for_view(740.0, 1.0, ResolvedTheme::Dark);
    let key_off = block_layout_cache_key(BlockId::new(1), 42, metrics.column_width, 1.0, false, false, &metrics);
    let key_on = block_layout_cache_key(BlockId::new(1), 42, metrics.column_width, 1.0, false, true, &metrics);
    assert_eq!(key_off.inputs.style_flags, 0);
    assert_eq!(key_on.inputs.style_flags, STYLE_FLAG_LANE_ROWS);
    assert_ne!(key_off, key_on);
    assert!(!key_off.inputs.same_layout_context(&key_on.inputs));

    let raw_lane = FIVE_STATE_FIXTURES[0].0;
    let doc_lane = make_doc(vec![agent_para_block(1, &["Checked tide offsets.", raw_lane])], 1);
    let plain_same_len = "Plain text paragraph without a lane prefix but matching length for comparison.";
    let doc_plain = make_doc(vec![agent_para_block(1, &["Checked tide offsets.", plain_same_len])], 1);

    let opts_off = opts_with(false);
    let size = Vec2::new(740.0, 500.0);

    // Flag off renders the exact raw `[lane ...]` text without lane row substitution.
    let mut view_off = ConversationView::new(4106);
    let cap_off = capture_default(&ctx, &mut clock, size, &mut view_off, &doc_lane, opts_off);
    let rect_off = find_text_rect(&cap_off.shapes, raw_lane).expect("flag off paints raw lane text");
    assert!(find_text_rect(&cap_off.shapes, "Working buoy-parser").is_none());

    // For a non-lane document, flag off and flag on produce identical block heights and rects.
    let mut view_plain_off = ConversationView::new(4107);
    let mut view_plain_on = ConversationView::new(4108);
    let cap_p_off = capture_default(&ctx, &mut clock, size, &mut view_plain_off, &doc_plain, opts_off);
    let cap_p_on = capture_default(&ctx, &mut clock, size, &mut view_plain_on, &doc_plain, opts_with(true));
    assert_eq!(cap_p_off.output.total_height, cap_p_on.output.total_height);
    assert_eq!(
        find_text_rect(&cap_p_off.shapes, plain_same_len),
        find_text_rect(&cap_p_on.shapes, plain_same_len)
    );
    assert!(rect_off.height() > 0.0);
    assert_idle_zero_repaints(&ctx, &mut clock, size, &mut view_off, &doc_lane, opts_off, "flag off");
}

#[test]
fn lane_rows_flag_change_marks_all_slots_unmeasured_and_remeasures_once_without_discard() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    // 450 px keeps the same 7-slot tail window (`5..12`) visible in both ON and OFF modes
    // while leaving `0..5` off-screen and unmeasured, so toggling ON -> OFF -> ON overwrites
    // every visible slot's cache entry and exercises a full re-layout on the return toggle.
    let size = Vec2::new(740.0, 450.0);

    let blocks: Vec<Block> = (1..=12u64)
        .map(|id| {
            let &(raw, _) = &FIVE_STATE_FIXTURES[usize::try_from(id % 5).expect("mod 5 fits")];
            agent_para_block(id, &[&format!("{} Checked harbour sensor {id}.", marker(id)), raw])
        })
        .collect();
    let doc = make_doc(blocks, 1);

    let mut view = ConversationView::new(4109);
    let opts_on = opts_with(true);
    let opts_off = opts_with(false);

    // Initial frame with flag ON: pre-measure and viewport share the exact key -> zero discard pass.
    let pass_before_on = ctx.cumulative_pass_nr();
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &doc, opts_on);
    let passes_on = ctx.cumulative_pass_nr() - pass_before_on;
    assert_eq!(
        passes_on, 1,
        "flag ON initial frame must not trigger request_discard on pass 0"
    );
    let premeasured_on = view.last_frame_offscreen_premeasures();
    assert!(premeasured_on > 0);
    assert_eq!(
        view.layout_stats().misses,
        u64::try_from(premeasured_on).expect("usize fits u64"),
        "viewport must hit every block pre-measured with flag ON (zero double layout)"
    );

    // Toggle flag ON -> OFF: every slot is marked unmeasured, visible slots re-measure ONCE, no discard.
    view.reset_layout_stats();
    let pass_before_toggle = ctx.cumulative_pass_nr();
    let cap_off = capture_default(&ctx, &mut clock, size, &mut view, &doc, opts_off);
    let passes_off = ctx.cumulative_pass_nr() - pass_before_toggle;
    assert_eq!(
        passes_off, 1,
        "flag OFF toggle must not trigger request_discard on pass 0"
    );
    // Off-screen slots (not visible in viewport) must have been marked unmeasured by the flag flip.
    assert!(
        view.virtual_list.slots().iter().any(|slot| !slot.measured),
        "flag change must mark all slots unmeasured (off-screen slots stay unmeasured until scrolled into view)"
    );
    let premeasured_off = view.last_frame_offscreen_premeasures();
    assert!(premeasured_off > 0);
    assert_eq!(
        view.layout_stats().misses,
        u64::try_from(premeasured_off).expect("usize fits u64"),
        "each visible block must be laid out exactly once on flag toggle"
    );
    assert!(find_text_rect(&cap_off.shapes, "[lane buoy-parser]").is_some());

    // Next steady frame with flag OFF builds zero layouts and does zero premeasures.
    view.reset_layout_stats();
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &doc, opts_off);
    assert_eq!(view.last_frame_offscreen_premeasures(), 0);
    assert_eq!(view.last_frame_shaped_galleys(), 0);
    assert_eq!(view.layout_stats().misses, 0);

    // Toggle back OFF -> ON: again single measure per visible block, zero discard pass.
    view.reset_layout_stats();
    let pass_before_back = ctx.cumulative_pass_nr();
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &doc, opts_on);
    assert_eq!(
        ctx.cumulative_pass_nr() - pass_before_back,
        1,
        "flag ON toggle must not trigger request_discard on pass 0"
    );
    assert_eq!(
        view.layout_stats().misses,
        u64::try_from(view.last_frame_offscreen_premeasures()).expect("usize fits u64")
    );
}

#[test]
fn lane_row_idle_frames_do_zero_layouts_zero_repaints_and_zero_parses() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let size = Vec2::new(740.0, 700.0);
    let opts = ConversationViewOptions::default();

    let blocks: Vec<Block> = FIVE_STATE_FIXTURES
        .iter()
        .enumerate()
        .map(|(i, &(raw, _))| agent_para_block(u64::try_from(i + 1).expect("u64"), &["Prose.", raw]))
        .collect();
    let doc = make_doc(blocks, 1);

    let mut view = ConversationView::new(4110);
    reset_lane_row_parse_count();
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &doc, opts);
    assert_eq!(
        lane_row_parse_count(),
        u64::try_from(FIVE_STATE_FIXTURES.len()).expect("u64"),
        "initial miss parses each visible lane row candidate exactly once"
    );

    // Settle floating scrollbar fade and assert zero layouts, zero repaints, zero parses on idle frames.
    for _ in 0..2 {
        clock.time += 0.5;
        let _ = capture_default(&ctx, &mut clock, size, &mut view, &doc, opts);
    }
    view.reset_layout_stats();
    reset_lane_row_parse_count();
    for step in 0..5 {
        let cap = capture_default(&ctx, &mut clock, size, &mut view, &doc, opts);
        assert_eq!(view.last_frame_shaped_galleys(), 0, "idle step {step} shaped galleys");
        assert_eq!(view.layout_stats().misses, 0, "idle step {step} had cache misses");
        assert_eq!(
            lane_row_parse_count(),
            0,
            "idle step {step} ran lane_row_at on cache hit"
        );
        assert_eq!(cap.repaint_delay, Duration::MAX, "idle step {step} requested a repaint");
    }
}

#[test]
fn streaming_paragraph_becoming_lane_row_keeps_anchor_at_tail_and_scrolled_up() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let size = Vec2::new(476.0, 420.0);
    let opts = ConversationViewOptions::default();

    let partial_lane = "[lane buoy-parser] work";
    let full_lane = "[lane buoy-parser] working | title: Autumn daylight offset fix across four northern harbour buoys | plan: inspect fixtures; update parser; verify table; run smoke | next: run tests";

    // Part A: at the live tail, streaming text completing into a lane row keeps bottom pinned in the same frame.
    let mut blocks = make_uniform_blocks(1, 20, 1);
    blocks.push(agent_para_block(
        21,
        &[&format!("{} Finished updating the parser.", marker(21)), partial_lane],
    ));
    let doc_partial = make_doc(blocks.clone(), 1);
    let mut tail_view = ConversationView::new(4111);
    let _ = capture_default(&ctx, &mut clock, size, &mut tail_view, &doc_partial, opts);
    assert!(tail_view.is_following_tail());

    blocks[20] = agent_para_block(
        21,
        &[&format!("{} Finished updating the parser.", marker(21)), full_lane],
    );
    let doc_complete = make_doc(blocks.clone(), 2);
    let pass_before = ctx.cumulative_pass_nr();
    let frame_n = capture_default(&ctx, &mut clock, size, &mut tail_view, &doc_complete, opts);
    assert_eq!(ctx.cumulative_pass_nr() - pass_before, 1);
    assert!(frame_n.output.is_at_bottom);
    assert!(tail_view.is_following_tail());
    let row_rect_n = find_text_rect(&frame_n.shapes, "Working buoy-parser run tests").expect("lane row painted");
    let frame_n1 = capture_default(&ctx, &mut clock, size, &mut tail_view, &doc_complete, opts);
    let row_rect_n1 = find_text_rect(&frame_n1.shapes, "Working buoy-parser run tests").expect("lane row in N+1");
    assert_exact_y(row_rect_n1.min.y, row_rect_n.min.y, "tail streaming lane row N vs N+1");
    assert_idle_zero_repaints(
        &ctx,
        &mut clock,
        size,
        &mut tail_view,
        &doc_complete,
        opts,
        "tail stream",
    );

    // Part B: scrolled up above a streaming block (and with a visible streaming block at the bottom of
    // the viewport), visible text above does not move by even a fraction of a pixel.
    let mut scrolled_view = ConversationView::new(4112);
    let mut scroll_blocks = make_uniform_blocks(1, 24, 1);
    scroll_blocks[12] = agent_para_block(13, &[&format!("{} Streaming target block.", marker(13)), partial_lane]);
    let sdoc_partial = make_doc(scroll_blocks.clone(), 1);
    let _ = capture_default(&ctx, &mut clock, size, &mut scrolled_view, &sdoc_partial, opts);
    assert_eq!(
        scrolled_view.scroll_to_block(BlockId::new(10), BlockAlign::Top),
        ScrollToBlock::Scheduled
    );
    let settled = capture_default(&ctx, &mut clock, size, &mut scrolled_view, &sdoc_partial, opts);
    assert!(!scrolled_view.is_following_tail());
    let (_, tag_above, y_before) =
        pick_visible_marker(&settled.shapes, &sdoc_partial, scrolled_view.last_layout().scroll_rect);
    let y_block10_before = find_text_y(&settled.shapes, &marker(10)).expect("block 10 visible above");

    scroll_blocks[12] = agent_para_block(13, &[&format!("{} Streaming target block.", marker(13)), full_lane]);
    let sdoc_complete = make_doc(scroll_blocks, 2);
    let pass_before_s = ctx.cumulative_pass_nr();
    let after_n = capture_default(&ctx, &mut clock, size, &mut scrolled_view, &sdoc_complete, opts);
    assert_eq!(ctx.cumulative_pass_nr() - pass_before_s, 1);
    assert_exact_y(
        find_text_y(&after_n.shapes, &tag_above).expect("anchor tag visible"),
        y_before,
        "scrolled up streaming lane row anchor",
    );
    assert_exact_y(
        find_text_y(&after_n.shapes, &marker(10)).expect("block 10 visible"),
        y_block10_before,
        "scrolled up block above streaming lane row",
    );
    assert_idle_zero_repaints(
        &ctx,
        &mut clock,
        size,
        &mut scrolled_view,
        &sdoc_complete,
        opts,
        "scrolled up stream",
    );
}

#[test]
fn lane_rows_flag_change_keeps_anchor_at_tail_and_scrolled_up() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let size = Vec2::new(476.0, 420.0);
    let opts_on = opts_with(true);
    let opts_off = opts_with(false);

    let long_lane = "[lane buoy-parser] working | title: Autumn daylight offset table calibration across four harbour stations | plan: read; parse; verify; export | next: run tests";
    let blocks: Vec<Block> = (1..=25u64)
        .map(|id| {
            if id % 2 == 0 {
                agent_para_block(id, &[&format!("{} Report from station {id}.", marker(id)), long_lane])
            } else {
                agent_para_block(id, &[&format!("{} Plain prose block {id}.", marker(id))])
            }
        })
        .collect();
    let doc = make_doc(blocks, 1);

    // Live tail: toggling flag ON -> OFF -> ON keeps bottom anchored in the same frame.
    let mut tail_view = ConversationView::new(4113);
    let _ = capture_default(&ctx, &mut clock, size, &mut tail_view, &doc, opts_on);
    let off_n = capture_default(&ctx, &mut clock, size, &mut tail_view, &doc, opts_off);
    assert!(off_n.output.is_at_bottom && tail_view.is_following_tail());
    let off_y_n = find_text_y(&off_n.shapes, &marker(25)).expect("last block painted off N");
    let off_n1 = capture_default(&ctx, &mut clock, size, &mut tail_view, &doc, opts_off);
    assert_exact_y(
        find_text_y(&off_n1.shapes, &marker(25)).expect("last block painted off N+1"),
        off_y_n,
        "flag off at tail N vs N+1",
    );
    let on_n = capture_default(&ctx, &mut clock, size, &mut tail_view, &doc, opts_on);
    assert!(on_n.output.is_at_bottom && tail_view.is_following_tail());
    assert_idle_zero_repaints(
        &ctx,
        &mut clock,
        size,
        &mut tail_view,
        &doc,
        opts_on,
        "flag toggle tail",
    );

    // Scrolled up to a prose anchor block (block 13) with lane rows both above and below it:
    // toggling flag ON -> OFF and OFF -> ON keeps block 13 at the exact same screen pixel.
    let mut scrolled_view = ConversationView::new(4114);
    let _ = capture_default(&ctx, &mut clock, size, &mut scrolled_view, &doc, opts_on);
    assert_eq!(
        scrolled_view.scroll_to_block(BlockId::new(13), BlockAlign::Top),
        ScrollToBlock::Scheduled
    );
    let base = capture_default(&ctx, &mut clock, size, &mut scrolled_view, &doc, opts_on);
    assert!(!scrolled_view.is_following_tail());
    let y_base = find_text_y(&base.shapes, &marker(13)).expect("anchor block 13 visible");

    let toggled_off = capture_default(&ctx, &mut clock, size, &mut scrolled_view, &doc, opts_off);
    let y_off = find_text_y(&toggled_off.shapes, &marker(13)).expect("anchor block 13 visible after flag off");
    assert_exact_y(y_off, y_base, "flag ON -> OFF scrolled up anchor");

    let toggled_on = capture_default(&ctx, &mut clock, size, &mut scrolled_view, &doc, opts_on);
    let y_on = find_text_y(&toggled_on.shapes, &marker(13)).expect("anchor block 13 visible after flag on");
    assert_exact_y(y_on, y_base, "flag OFF -> ON scrolled up anchor");
    assert_idle_zero_repaints(
        &ctx,
        &mut clock,
        size,
        &mut scrolled_view,
        &doc,
        opts_on,
        "flag toggle scrolled up",
    );
}

#[test]
fn lane_row_selection_copies_drawn_text_and_clicks_emit_no_action() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let size = Vec2::new(740.0, 500.0);
    let opts = ConversationViewOptions::default();

    let raw = FIVE_STATE_FIXTURES[0].0;
    let expected = parse_lane_line(raw).expect("fixture parses").row_text();
    let doc = make_doc(vec![agent_para_block(1, &["Updated tide offsets.", raw])], 1);
    let mut view = ConversationView::new(4115);

    let (full, _) = run_events_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, opts);
    let row_rect = find_text_rect(&full.shapes, &expected).expect("painted lane row rect");

    // Clicking the row emits zero ConversationActions.
    let click_pos = row_rect.center();
    let (_, press_out) = run_events_frame(
        &ctx,
        &mut clock,
        size,
        vec![egui::Event::PointerMoved(click_pos), primary_button(click_pos, true)],
        &mut view,
        &doc,
        opts,
    );
    let (_, release_out) = run_events_frame(
        &ctx,
        &mut clock,
        size,
        vec![primary_button(click_pos, false)],
        &mut view,
        &doc,
        opts,
    );
    assert_eq!(press_out.actions, []);
    assert_eq!(release_out.actions, []);

    // Drag-selecting across the lane row and copying yields the drawn text, not the raw `[lane ...]` line.
    let y = row_rect.center().y;
    let start = pos2(row_rect.min.x + 1.0, y);
    let end = pos2(row_rect.max.x - 1.0, y);
    let _ = run_events_frame(
        &ctx,
        &mut clock,
        size,
        vec![egui::Event::PointerMoved(start), primary_button(start, true)],
        &mut view,
        &doc,
        opts,
    );
    let _ = run_events_frame(
        &ctx,
        &mut clock,
        size,
        vec![egui::Event::PointerMoved(end)],
        &mut view,
        &doc,
        opts,
    );
    let _ = run_events_frame(
        &ctx,
        &mut clock,
        size,
        vec![primary_button(end, false)],
        &mut view,
        &doc,
        opts,
    );
    let (copy_out, _) = run_events_frame(&ctx, &mut clock, size, vec![egui::Event::Copy], &mut view, &doc, opts);
    let copied: Vec<String> = copy_out
        .platform_output
        .commands
        .into_iter()
        .filter_map(|cmd| match cmd {
            egui::OutputCommand::CopyText(text) => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(copied, vec![expected]);
}

#[test]
fn lane_row_estimate_and_drawn_height_comparison_across_widths() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();

    for width in [476.0_f32, 740.0, 936.0] {
        let metrics = ConversationMetrics::for_view(width, 1.0, ResolvedTheme::Dark);
        let inputs =
            block_layout_cache_key(BlockId::new(0), 0, metrics.column_width, 1.0, false, true, &metrics).inputs;
        for (idx, &(raw, state)) in FIVE_STATE_FIXTURES.iter().enumerate() {
            let doc = make_doc(vec![agent_para_block(u64::try_from(idx + 1).expect("u64"), &[raw])], 1);
            let mut vlist = VirtualListState::default();
            vlist.sync_document(&doc, inputs, false, &metrics);
            let est_h = vlist.slots()[0].height;

            let mut view_on = ConversationView::new(4120);
            let mut view_off = ConversationView::new(4121);
            let drawn_on = capture_default(
                &ctx,
                &mut clock,
                Vec2::new(width, 400.0),
                &mut view_on,
                &doc,
                opts_with(true),
            )
            .output
            .total_height;
            let drawn_off = capture_default(
                &ctx,
                &mut clock,
                Vec2::new(width, 400.0),
                &mut view_off,
                &doc,
                opts_with(false),
            )
            .output
            .total_height;

            assert!(est_h > 0.0 && drawn_on > 0.0 && drawn_off > 0.0);
            assert!(
                drawn_on <= drawn_off + 0.5,
                "width={width} {state:?}: lane row height {drawn_on} should not exceed raw paragraph height {drawn_off}"
            );
            eprintln!(
                "LANE_ROW_HEIGHT width={width:.0} state={state:?} est={est_h:.2} drawn_row={drawn_on:.2} drawn_raw={drawn_off:.2} est_minus_row={:+.2} raw_minus_row={:+.2}",
                est_h - drawn_on,
                drawn_off - drawn_on
            );
        }
    }
}

#[path = "show_row_tests.rs"]
mod show_row_tests;
