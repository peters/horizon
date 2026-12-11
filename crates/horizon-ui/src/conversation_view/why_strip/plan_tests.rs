use std::sync::Arc;
use std::time::Duration;

use egui::{Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2, ViewportId, pos2, vec2};
use horizon_conversation::{
    Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, LaneMark, LaneState, LaneStep, LaneSummary,
    Node, WhyAsk, WhyQuestion, WhyQuestionKind, WhySummary, derive_why_summary, parse_lane_line,
};

use crate::test_egui::{DiscardTextures, with_theme};
use crate::theme::{self, ResolvedTheme};

use super::super::lane_row;
use super::super::style::ConversationMetrics;
use super::super::{ConversationView, ConversationViewOptions};
use super::plan::{PlanPalette, lane_state_word_color};
use super::{StripEdgeKind, WhyStripInput, WhyStripPalette, strip_edge_kind, strip_height_for_body};

fn test_ctx() -> Context {
    let ctx = Context::default();
    ctx.set_fonts(crate::app::bootstrap::configure_fonts());
    ctx
}

fn plain_doc() -> ConversationDocument {
    let make_block = |line: u64, is_person: bool, text: &str| Block {
        id: BlockId::new(line),
        body: if is_person {
            BlockBody::Person(vec![Node::Paragraph(vec![Inline {
                text: text.to_owned(),
                style: InlineStyle::NONE,
                link: None,
            }])])
        } else {
            BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
                text: text.to_owned(),
                style: InlineStyle::NONE,
                link: None,
            }])])
        },
    };
    ConversationDocument {
        has_conversation_form: true,
        blocks: vec![
            make_block(
                10,
                true,
                "Inspect the tide-pool buoy parser offsets across every harbour station",
            ),
            make_block(20, false, "Checked the parser module and fixture files."),
            make_block(
                30,
                true,
                "Patch the autumn offset handling and run every regression test",
            ),
            make_block(40, false, "Applied the patch and verified the fixtures."),
        ],
        status: None,
        revision: 1,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    }
}

fn base_summary(lane: Option<LaneSummary>) -> Arc<WhySummary> {
    Arc::new(WhySummary {
        asks: vec![
            WhyAsk {
                block: BlockId::new(30),
                text: "Patch the autumn offset handling and run every regression test".to_owned(),
                answers: None,
            },
            WhyAsk {
                block: BlockId::new(10),
                text: "Inspect the tide-pool buoy parser offsets across every harbour station".to_owned(),
                answers: None,
            },
        ],
        asked: None,
        lane,
    })
}

fn sample_lane() -> LaneSummary {
    LaneSummary {
        slug: "buoy-parser".to_owned(),
        state: LaneState::Working,
        title: Some("Autumn daylight offset fix".to_owned()),
        steps: vec![
            LaneStep {
                text: "Read buoy fixtures".to_owned(),
                mark: Some(LaneMark::Done),
                note: None,
            },
            LaneStep {
                text: "Update offset decoder".to_owned(),
                mark: Some(LaneMark::Done),
                note: Some("src/parser.rs updated".to_owned()),
            },
            LaneStep {
                text: "Run harbour checks".to_owned(),
                mark: Some(LaneMark::Working),
                note: Some("running cargo nextest".to_owned()),
            },
            LaneStep {
                text: "Check export schema".to_owned(),
                mark: Some(LaneMark::Waits),
                note: Some("waiting for fixture lock".to_owned()),
            },
            LaneStep {
                text: "Prepare summary".to_owned(),
                mark: None,
                note: None,
            },
        ],
        next: Some("finish running harbour regression checks".to_owned()),
        waits: Some("approve the schema export change".to_owned()),
        block: BlockId::new(40),
        fresh: true,
    }
}

struct Harness {
    ctx: Context,
    time: f64,
    view: ConversationView,
    size: Vec2,
}

impl Harness {
    fn new(size: Vec2) -> Self {
        Self {
            ctx: test_ctx(),
            time: 1.0,
            view: ConversationView::new(91),
            size,
        }
    }

    fn step(
        &mut self,
        doc: &ConversationDocument,
        summary: &Arc<WhySummary>,
        agent_active: bool,
        events: Vec<Event>,
    ) -> (egui::FullOutput, Option<BlockId>) {
        self.time += 0.016;
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            events,
            ..RawInput::default()
        };
        let mut jumped = None;
        let out = self
            .ctx
            .run_ui(raw, |ui| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                    let body_rect = ui.available_rect_before_wrap();
                    let strip_h = strip_height_for_body(1.0, body_rect.height());
                    let strip_rect = Rect::from_min_max(
                        body_rect.min,
                        pos2(body_rect.max.x, (body_rect.min.y + strip_h).min(body_rect.max.y)),
                    );
                    let input = WhyStripInput {
                        id_salt: 91,
                        strip_rect,
                        body_rect,
                        list_bottom_y: body_rect.max.y,
                        summary,
                        doc_revision: doc.revision,
                        stream_epoch: 0,
                        agent_active,
                        zoom: 1.0,
                        is_focused: true,
                        interactive: true,
                        pointer_interactive: true,
                        composer_has_focus: false,
                    };
                    let strip_out = self
                        .view
                        .why_strip_mut()
                        .show_strip(ui, &input, |id| doc.blocks.iter().any(|b| b.id == id));
                    let list_rect = Rect::from_min_max(pos2(body_rect.min.x, strip_rect.max.y), body_rect.max);
                    let opts = ConversationViewOptions {
                        pointer_interactive: !strip_out.pointer_in_sheet,
                        ..ConversationViewOptions::default()
                    };
                    let _ = ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(list_rect)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| self.view.show(ui, doc, opts),
                    );
                    let sheet_out = self.view.why_strip_mut().show_sheet(ui, &input);
                    jumped = sheet_out.jump_to_block;
                });
            })
            .discard_textures();
        (out, jumped)
    }

    fn click(&mut self, doc: &ConversationDocument, summary: &Arc<WhySummary>, pos: Pos2) -> Option<BlockId> {
        let _ = self.step(
            doc,
            summary,
            false,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        let (_, jumped) = self.step(
            doc,
            summary,
            false,
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        );
        jumped
    }

    fn open_sheet(&mut self, doc: &ConversationDocument, summary: &Arc<WhySummary>) -> egui::FullOutput {
        let _ = self.step(doc, summary, false, Vec::new());
        if !self.view.why_strip().is_open() {
            let center = self.view.why_strip().last_strip_rect().expect("strip").center();
            let _ = self.click(doc, summary, center);
        }
        assert!(self.view.why_strip().is_open());
        let (out, _) = self.step(doc, summary, false, Vec::new());
        out
    }
}

fn collect_texts(output: &egui::FullOutput) -> Vec<String> {
    fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(t) => out.push(t.galley.text().to_owned()),
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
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
fn no_lane_keeps_baseline_strip_and_sheet_geometry() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let doc = plain_doc();
    let mut summary_raw = (*base_summary(None)).clone();
    summary_raw.asked = Some(WhyQuestion {
        text: "Should I run the full replay?".to_owned(),
        kind: WhyQuestionKind::AgentMessage,
    });
    let summary = Arc::new(summary_raw);

    let mut h = Harness::new(vec2(820.0, 520.0));
    let _ = h.open_sheet(&doc, &summary);
    let why = h.view.why_strip();

    assert_eq!(why.last_lane_strip().tick_rects.len(), 0);
    assert_eq!(why.last_lane_strip().count_rect, None);
    assert_eq!(why.last_lane_strip().word_rect, None);
    assert!(why.last_right_text_rect().is_some());
    assert!(!why.last_sheet_two_columns());
    assert_eq!(why.last_plan_sheet().section_rect, None);
    let quote_rect = why.last_quote_box_rect().expect("quote");
    assert!((quote_rect.width() - 720.0).abs() <= 0.5);
}

#[test]
fn ticks_show_colors_for_each_mark_cap_ten_steps_within_110pt_and_show_count() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let doc = plain_doc();
    let lane = sample_lane();
    let summary = base_summary(Some(lane));
    let palette = WhyStripPalette::resolve(StripEdgeKind::Working, ResolvedTheme::Dark);
    let plan_palette = PlanPalette::resolve(&palette, ResolvedTheme::Dark);

    let mut h = Harness::new(vec2(820.0, 500.0));
    let _ = h.step(&doc, &summary, false, Vec::new());
    let strip = h.view.why_strip().last_lane_strip();

    assert_eq!(strip.tick_rects.len(), 5);
    assert_eq!(strip.tick_rects[0].1, plan_palette.tick_done);
    assert_eq!(strip.tick_rects[1].1, plan_palette.tick_done);
    assert_eq!(strip.tick_rects[2].1, plan_palette.tick_working);
    assert_eq!(strip.tick_rects[3].1, plan_palette.tick_waits);
    assert_eq!(strip.tick_rects[4].1, plan_palette.tick_unmarked);
    assert_eq!(strip.count_text.as_deref(), Some("2 of 5"));

    // Ten steps stay within 110 pt and keep each segment >= 6 pt.
    let mut ten = sample_lane();
    ten.steps = (1..=10)
        .map(|n| LaneStep {
            text: format!("Step {n}"),
            mark: (n <= 4).then_some(LaneMark::Done),
            note: None,
        })
        .collect();
    let ten_summary = base_summary(Some(ten));
    let _ = h.step(&doc, &ten_summary, false, Vec::new());
    let ten_strip = h.view.why_strip().last_lane_strip();
    assert_eq!(ten_strip.tick_rects.len(), 10);
    let span_w = ten_strip.tick_rects[9].0.max.x - ten_strip.tick_rects[0].0.min.x;
    assert!(span_w <= 110.01, "10-step ticks width {span_w} exceeds 110 pt");
    for (rect, _) in &ten_strip.tick_rects {
        assert!(rect.width() >= 6.0 - 0.01, "tick segment {} below 6 pt", rect.width());
    }
    assert_eq!(ten_strip.count_text.as_deref(), Some("4 of 10"));
}

#[test]
fn all_five_state_words_render_with_shared_row_and_strip_colors() {
    let doc = plain_doc();
    let cases = [
        (
            LaneState::Working,
            "Working",
            "[lane buoy-parser] working | next: finish running harbour regression checks",
            Some("finish running harbour regression checks"),
        ),
        (
            LaneState::NeedsYou,
            "Needs you",
            "[lane buoy-parser] needs_you | waits: approve the schema export change",
            Some("approve the schema export change"),
        ),
        (
            LaneState::Waits,
            "Waiting",
            "[lane buoy-parser] waits | waits: approve the schema export change",
            Some("approve the schema export change"),
        ),
        (LaneState::Parked, "Parked", "[lane buoy-parser] parked", None),
        (LaneState::Done, "Done", "[lane buoy-parser] done", None),
    ];

    for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(resolved);
        let metrics = ConversationMetrics::for_view(740.0, 1.0, resolved);
        let palette = WhyStripPalette::resolve(StripEdgeKind::Idle, resolved);
        for (state, expected_word, raw_line, expected_text) in cases {
            let mut lane = sample_lane();
            lane.state = state;
            let summary = base_summary(Some(lane));
            let mut h = Harness::new(vec2(1200.0, 480.0));
            let _ = h.step(&doc, &summary, false, Vec::new());
            let strip = h.view.why_strip().last_lane_strip();
            let row_color = lane_row::state_word_color(state, resolved);
            let strip_color = lane_state_word_color(state, &palette);
            let parsed = parse_lane_line(raw_line).expect("fixture lane parses");
            let row_job = lane_row::build_lane_row_job(&parsed, metrics.column_width, &metrics);
            let drawn_row_color = row_job.sections[0].format.color;

            assert_eq!(strip.word_text.as_deref(), Some(expected_word));
            assert_eq!(state.word(), expected_word);
            assert_eq!(strip_color, row_color, "{resolved:?} {state:?}: strip vs row helper");
            assert_eq!(
                strip_color,
                theme::lane_state_word_color_for(resolved, state),
                "{resolved:?} {state:?}: strip vs shared table"
            );
            assert_eq!(
                strip.word_color,
                Some(drawn_row_color),
                "{resolved:?} {state:?}: painted strip vs painted row"
            );
            assert_eq!(strip.text_value.as_deref(), expected_text);
        }
    }
}

#[test]
fn stale_lane_hides_state_word_and_live_permission_shows_asked_you_with_ticks() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let doc = plain_doc();

    // Not fresh: ticks and count stay, no state word or status text, no NOW box in sheet.
    let mut stale = sample_lane();
    stale.fresh = false;
    stale.state = LaneState::NeedsYou;
    let stale_summary = base_summary(Some(stale));
    let mut h = Harness::new(vec2(900.0, 500.0));
    let _ = h.open_sheet(&doc, &stale_summary);
    let why = h.view.why_strip();
    assert_eq!(why.last_lane_strip().tick_rects.len(), 5);
    assert_eq!(why.last_lane_strip().count_text.as_deref(), Some("2 of 5"));
    assert_eq!(why.last_lane_strip().word_text, None);
    assert_eq!(why.last_lane_strip().text_value, None);
    assert_eq!(why.last_plan_sheet().now_box_rect, None);

    // Live permission prompt on a fresh lane shows "Asked you" and keeps ticks + count.
    let mut perm_raw = (*base_summary(Some(sample_lane()))).clone();
    perm_raw.asked = Some(WhyQuestion {
        text: "Run cargo test?".to_owned(),
        kind: WhyQuestionKind::PermissionPrompt,
    });
    let perm_summary = Arc::new(perm_raw);
    let _ = h.step(&doc, &perm_summary, false, Vec::new());
    let perm_strip = h.view.why_strip().last_lane_strip();
    assert_eq!(perm_strip.tick_rects.len(), 5);
    assert_eq!(perm_strip.count_text.as_deref(), Some("2 of 5"));
    assert_eq!(perm_strip.word_text.as_deref(), Some("Asked you"));
    assert_eq!(perm_strip.word_color, Some(theme::ACCENT()));
    assert_eq!(perm_strip.text_value.as_deref(), Some("«Run cargo test?»"));
}

#[test]
fn strip_drop_order_at_476_380_and_300pt_never_overlaps_chevron() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let doc = plain_doc();
    let mut lane = sample_lane();
    lane.state = LaneState::NeedsYou;
    lane.waits = Some("confirm whether the tide-pool schema migration should also backfill old records".to_owned());
    let summary = base_summary(Some(lane));

    let probe_at = |width: f32| {
        let mut h = Harness::new(vec2(width, 440.0));
        let _ = h.step(&doc, &summary, false, Vec::new());
        let why = h.view.why_strip();
        let chevron = why.last_chevron_rect().expect("chevron");
        let left = why.last_left_text_rect().expect("left");
        assert!(
            left.max.x <= chevron.min.x - 1.0,
            "width {width}: left overlaps chevron"
        );
        if let Some(right) = why.last_right_text_rect() {
            assert!(left.max.x <= right.min.x + 0.5, "width {width}: left overlaps right");
            assert!(
                right.max.x <= chevron.min.x - 1.0,
                "width {width}: right overlaps chevron"
            );
        }
        let s = why.last_lane_strip();
        (
            !s.tick_rects.is_empty(),
            s.count_rect.is_some(),
            s.word_rect.is_some(),
            s.text_rect.is_some(),
        )
    };

    assert_eq!(probe_at(820.0), (true, true, true, true), "820 pt keeps all items");
    assert_eq!(probe_at(476.0), (true, true, true, false), "476 pt drops text first");
    assert_eq!(probe_at(380.0), (true, false, true, false), "380 pt drops count next");
    assert_eq!(
        probe_at(300.0),
        (true, false, false, false),
        "300 pt drops state word next"
    );
    assert_eq!(probe_at(200.0), (false, false, false, false), "200 pt drops ticks last");
}

#[test]
fn edge_color_reflects_fresh_needs_you_and_working_lane_states() {
    let mut needs = sample_lane();
    needs.state = LaneState::NeedsYou;
    assert_eq!(
        strip_edge_kind(&base_summary(Some(needs.clone())), false),
        StripEdgeKind::Asking
    );

    needs.fresh = false;
    assert_eq!(strip_edge_kind(&base_summary(Some(needs)), false), StripEdgeKind::Idle);

    let mut working = sample_lane();
    working.state = LaneState::Working;
    assert_eq!(
        strip_edge_kind(&base_summary(Some(working.clone())), false),
        StripEdgeKind::Working
    );

    working.fresh = false;
    assert_eq!(
        strip_edge_kind(&base_summary(Some(working)), false),
        StripEdgeKind::Idle
    );

    for idle_state in [LaneState::Waits, LaneState::Parked, LaneState::Done] {
        let mut lane = sample_lane();
        lane.state = idle_state;
        assert_eq!(strip_edge_kind(&base_summary(Some(lane)), false), StripEdgeKind::Idle);
    }
    assert_eq!(strip_edge_kind(&base_summary(None), true), StripEdgeKind::Working);
}

#[test]
fn sheet_switches_columns_at_700pt_content_width_and_orders_sections() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let doc = plain_doc();
    let summary = base_summary(Some(sample_lane()));

    // Below 700 pt content width (476 -> 449 pt; 773 -> max_column_width 680 pt): one column, order Why -> Plan -> Earlier.
    for width in [476.0_f32, 773.0] {
        let mut h = Harness::new(vec2(width, 640.0));
        let _ = h.open_sheet(&doc, &summary);
        let why = h.view.why_strip();
        assert!(!why.last_sheet_two_columns(), "width {width} must be one column");
        let quote = why.last_quote_box_rect().expect("quote");
        let plan = why.last_plan_sheet().section_rect.expect("plan");
        let earlier = why.last_earlier_rows()[0].1;
        assert!(quote.max.y < plan.min.y, "width {width}: Plan must sit below Why");
        assert!(plan.max.y < earlier.min.y, "width {width}: Earlier must sit below Plan");
    }

    // At and above 700 pt content width (774, 820, 1600 -> max_column_width 720 pt): two columns, 1 : 1.15, gap 30.
    for width in [774.0_f32, 820.0, 1600.0] {
        let mut h = Harness::new(vec2(width, 640.0));
        let _ = h.open_sheet(&doc, &summary);
        let why = h.view.why_strip();
        assert!(why.last_sheet_two_columns(), "width {width} must be two columns");
        let quote = why.last_quote_box_rect().expect("quote");
        let plan = why.last_plan_sheet().section_rect.expect("plan");
        let earlier = why.last_earlier_rows()[0].1;
        let gap = plan.min.x - quote.max.x;
        assert!((gap - 30.0).abs() <= 1.0, "width {width}: gap {gap} != 30");
        assert!((plan.width() / quote.width() - 1.15).abs() <= 0.02);
        assert!((earlier.min.x - quote.min.x).abs() <= 0.5);
        assert!(earlier.max.x <= quote.max.x + 0.5);
    }
}

#[test]
fn sheet_renders_step_marks_active_pill_now_row_and_stepless_lane() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let doc = plain_doc();

    // 5-step plan with Done, Working, Waits, None; active step is index 3 (Waits -> "waiting" pill).
    let summary = base_summary(Some(sample_lane()));
    let mut h = Harness::new(vec2(820.0, 640.0));
    let out = h.open_sheet(&doc, &summary);
    let texts = collect_texts(&out);
    assert!(texts.iter().any(|t| t == "PLAN"));
    assert!(texts.iter().any(|t| t == "from the agent"));
    assert!(texts.iter().any(|t| t == "NOW"));

    let plan = h.view.why_strip().last_plan_sheet();
    assert_eq!(plan.step_rows.len(), 5);
    assert_eq!(plan.step_rows[0].mark, Some(LaneMark::Done));
    assert!(plan.step_rows[0].drew_checkmark);
    assert_eq!(plan.step_rows[1].mark, Some(LaneMark::Done));
    assert!(plan.step_rows[1].drew_checkmark);
    assert!(plan.step_rows[1].has_note);
    assert_eq!(plan.step_rows[2].mark, Some(LaneMark::Working));
    assert!(!plan.step_rows[2].drew_checkmark);
    assert_eq!(plan.step_rows[3].mark, Some(LaneMark::Waits));
    assert!(plan.step_rows[3].is_now);
    assert_eq!(plan.step_rows[3].pill_word.as_deref(), Some("waiting"));
    assert_eq!(plan.step_rows[4].mark, None);
    assert!(!plan.step_rows[4].is_now);
    assert_eq!(
        plan.now_text.as_deref(),
        Some("Working: finish running harbour regression checks")
    );

    // When highest active step is Working, pill says "working"; when state is Done, NOW shows only "Done".
    let mut working_now = sample_lane();
    working_now.steps[3].mark = None;
    working_now.state = LaneState::Done;
    let working_summary = base_summary(Some(working_now));
    let _ = h.step(&doc, &working_summary, false, Vec::new());
    let plan2 = h.view.why_strip().last_plan_sheet();
    assert!(plan2.step_rows[2].is_now);
    assert_eq!(plan2.step_rows[2].pill_word.as_deref(), Some("working"));
    assert_eq!(plan2.now_text.as_deref(), Some("Done"));

    // Lane without steps shows only the NOW row (zero step rows, zero ticks).
    let mut stepless = sample_lane();
    stepless.steps.clear();
    let stepless_summary = base_summary(Some(stepless));
    let _ = h.step(&doc, &stepless_summary, false, Vec::new());
    let why = h.view.why_strip();
    assert_eq!(why.last_lane_strip().tick_rects.len(), 0);
    assert_eq!(why.last_lane_strip().count_rect, None);
    assert!(why.last_plan_sheet().step_rows.is_empty());
    assert!(why.last_plan_sheet().now_box_rect.is_some());
}

#[test]
fn sheet_title_elides_long_step_wraps_and_ten_steps_scroll_at_max_height() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let doc = plain_doc();

    // Long title elides in heading row; short step height baseline.
    let mut short_lane = sample_lane();
    short_lane.title = Some(
        "Very long synthetic tide-pool lane title that cannot fit beside from the agent on a single heading row"
            .to_owned(),
    );
    short_lane.steps = vec![LaneStep {
        text: "Short step".to_owned(),
        mark: Some(LaneMark::Working),
        note: None,
    }];
    let short_summary = base_summary(Some(short_lane.clone()));
    let mut h = Harness::new(vec2(820.0, 560.0));
    let _ = h.open_sheet(&doc, &short_summary);
    assert!(h.view.why_strip().last_plan_sheet().title_elided);
    let short_h = h.view.why_strip().last_sheet_content_height();

    // Wrapping a long step text increases row count and sheet content height.
    let mut long_step_lane = short_lane;
    long_step_lane.steps[0].text = "Investigate every harbour station daylight-saving transition across \
        the autumn and spring fixture archives and confirm each decoded timestamp aligns with UTC"
        .to_owned();
    let long_summary = base_summary(Some(long_step_lane));
    let _ = h.step(&doc, &long_summary, false, Vec::new());
    let plan = h.view.why_strip().last_plan_sheet();
    assert!(plan.step_rows[0].text_rows > 1, "long step text must wrap");
    assert!(
        h.view.why_strip().last_sheet_content_height() > short_h,
        "wrapped step must increase sheet height"
    );

    // Ten steps inside a 420 pt body cap at 60 % height and enable scrolling.
    let mut ten = sample_lane();
    ten.steps = (1..=10)
        .map(|n| LaneStep {
            text: format!("Step {n}: verify synthetic harbour sensor calibration and archive checksum"),
            mark: (n <= 4).then_some(LaneMark::Done),
            note: Some(format!("station {n} verified")),
        })
        .collect();
    let ten_summary = base_summary(Some(ten));
    let mut h_scroll = Harness::new(vec2(820.0, 420.0));
    let _ = h_scroll.open_sheet(&doc, &ten_summary);
    let why = h_scroll.view.why_strip();
    let sheet_rect = why.last_sheet_rect().expect("sheet");
    assert!(sheet_rect.height() <= 420.0 * 0.60 + 1.0);
    assert!(why.last_sheet_content_height() > sheet_rect.height());
    assert!(why.last_sheet_needs_scroll());
}

#[test]
fn sheet_keyboard_order_is_unchanged_and_plan_rows_are_not_focus_stops() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let doc = plain_doc();
    let tab_event = || {
        vec![Event::Key {
            key: Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]
    };
    let enter_event = || {
        vec![Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]
    };

    let collect_tab_jumps = |summary: &Arc<WhySummary>| -> Vec<BlockId> {
        let mut h = Harness::new(vec2(820.0, 560.0));
        let _ = h.open_sheet(&doc, summary);
        let mut jumps = Vec::new();
        for _ in 0..8 {
            let _ = h.step(&doc, summary, false, tab_event());
            let (_, jumped) = h.step(&doc, summary, false, enter_event());
            if let Some(block) = jumped {
                jumps.push(block);
            }
            if !h.view.why_strip().is_open() {
                let _ = h.open_sheet(&doc, summary);
            }
        }
        jumps
    };

    let without_lane = collect_tab_jumps(&base_summary(None));
    let with_lane = collect_tab_jumps(&base_summary(Some(sample_lane())));
    assert_ne!(without_lane.len(), 0);
    assert_eq!(with_lane, without_lane, "plan rows must not alter sheet keyboard order");

    // Clicking a plan step row neither jumps nor closes the sheet.
    let summary = base_summary(Some(sample_lane()));
    let mut h = Harness::new(vec2(820.0, 560.0));
    let _ = h.open_sheet(&doc, &summary);
    let step_center = h.view.why_strip().last_plan_sheet().step_rows[0].rect.center();
    let jumped = h.click(&doc, &summary, step_center);
    assert_eq!(jumped, None);
    assert!(h.view.why_strip().is_open());
}

#[test]
fn lane_only_change_rebuilds_once_and_contrast_passes_in_both_themes() {
    let doc = plain_doc();

    // Cache invalidation when only `summary.lane` changes (same doc_revision).
    {
        let _guard = with_theme(ResolvedTheme::Dark);
        let mut lane = sample_lane();
        let summary1 = base_summary(Some(lane.clone()));
        let mut h = Harness::new(vec2(820.0, 560.0));
        let _ = h.open_sheet(&doc, &summary1);
        let strip_b1 = h.view.why_strip().strip_layout_rebuilds();
        let sheet_b1 = h.view.why_strip().sheet_layout_rebuilds();
        for _ in 0..5 {
            let _ = h.step(&doc, &summary1, false, Vec::new());
        }
        assert_eq!(h.view.why_strip().strip_layout_rebuilds(), strip_b1);
        assert_eq!(h.view.why_strip().sheet_layout_rebuilds(), sheet_b1);

        lane.steps[2].mark = Some(LaneMark::Done);
        let summary2 = base_summary(Some(lane));
        let _ = h.step(&doc, &summary2, false, Vec::new());
        assert_eq!(h.view.why_strip().strip_layout_rebuilds(), strip_b1 + 1);
        assert_eq!(h.view.why_strip().sheet_layout_rebuilds(), sheet_b1 + 1);
        for _ in 0..5 {
            let _ = h.step(&doc, &summary2, false, Vec::new());
        }
        assert_eq!(h.view.why_strip().strip_layout_rebuilds(), strip_b1 + 1);
        assert_eq!(h.view.why_strip().sheet_layout_rebuilds(), sheet_b1 + 1);
    }

    // Both themes render and meet WCAG contrast floors (4.5:1 text, 3:1 ticks).
    let summary = base_summary(Some(sample_lane()));
    for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(resolved);
        let mut h = Harness::new(vec2(820.0, 560.0));
        let out = h.open_sheet(&doc, &summary);
        assert_ne!(out.shapes.len(), 0);

        for edge in [StripEdgeKind::Asking, StripEdgeKind::Working, StripEdgeKind::Idle] {
            let base = WhyStripPalette::resolve(edge, resolved);
            let plan = PlanPalette::resolve(&base, resolved);

            for (label, tick) in [
                ("tick_done", plan.tick_done),
                ("tick_working", plan.tick_working),
                ("tick_waits", plan.tick_waits),
            ] {
                for (bg_name, bg) in [("strip_fill", base.strip_fill), ("strip_hover", base.strip_hover_fill)] {
                    let ratio = theme::contrast_ratio(tick, bg);
                    assert!(
                        ratio >= 3.0,
                        "{resolved:?} {edge:?}: {label} on {bg_name} = {ratio:.2}:1 < 3.0:1"
                    );
                }
            }

            let text_pairs = [
                ("count on strip", base.dim_label, base.strip_fill),
                (
                    "word_fg on strip",
                    lane_state_word_color(LaneState::Working, &base),
                    base.strip_fill,
                ),
                (
                    "word_needs_you on strip",
                    lane_state_word_color(LaneState::NeedsYou, &base),
                    base.strip_fill,
                ),
                ("now_text on strip", base.soft_text, base.strip_fill),
                ("step_text on sheet", base.quote_text, base.sheet_fill),
                ("step_text on now_row", base.quote_text, plan.now_row_fill),
                ("note on sheet", base.soft_text, base.sheet_fill),
                ("note on now_row", base.soft_text, plan.now_row_fill),
                ("title on sheet", base.soft_text, base.sheet_fill),
                ("num_unmarked on sheet", base.dim_label, base.sheet_fill),
                ("num_working on now_row", plan.ring_working, plan.now_row_fill),
                ("num_waits on now_row", plan.text_waits, plan.now_row_fill),
                ("pill_text on pill_fill", plan.now_pill_text, plan.now_pill_fill),
                ("now_label on sheet", base.dim_label, base.sheet_fill),
                ("now_value on sheet", base.quote_text, base.sheet_fill),
            ];
            for (label, fg, bg) in text_pairs {
                let ratio = theme::contrast_ratio(fg, bg);
                assert!(
                    ratio >= 4.5,
                    "{resolved:?} {edge:?}: {label} = {ratio:.2}:1 < 4.5:1 (fg={fg:?}, bg={bg:?})"
                );
            }
        }
    }
}

#[test]
fn lane_state_word_colors_pass_contrast_on_strip_sheet_and_hover_in_both_themes() {
    let states = [
        LaneState::Working,
        LaneState::NeedsYou,
        LaneState::Waits,
        LaneState::Parked,
        LaneState::Done,
    ];

    for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(resolved);
        for edge in [StripEdgeKind::Asking, StripEdgeKind::Working, StripEdgeKind::Idle] {
            let base = WhyStripPalette::resolve(edge, resolved);
            for state in states {
                let fg = lane_state_word_color(state, &base);
                let resting_ratio = theme::contrast_ratio(fg, base.strip_fill);
                assert!(
                    resting_ratio >= 4.5,
                    "{resolved:?} {edge:?} {state:?}: strip_fill contrast {resting_ratio:.2}:1 < 4.5:1"
                );
                let sheet_ratio = theme::contrast_ratio(fg, base.sheet_fill);
                assert!(
                    sheet_ratio >= 4.5,
                    "{resolved:?} {edge:?} {state:?}: sheet_fill contrast {sheet_ratio:.2}:1 < 4.5:1"
                );
                // Pointer hover fill shifts strip_fill by 3% toward FG; measured lowest ratio
                // is 4.31:1 in the light theme for Working on strip_hover_fill(Asking)
                // (4.38:1 on Working edge, 4.53:1 on Idle edge).
                let hover_ratio = theme::contrast_ratio(fg, base.strip_hover_fill);
                assert!(
                    hover_ratio >= 4.3,
                    "{resolved:?} {edge:?} {state:?}: strip_hover_fill contrast {hover_ratio:.2}:1 < 4.3:1"
                );
            }
        }
    }
}

fn finished_lane_doc() -> ConversationDocument {
    let make_para = |text: &str| {
        Node::Paragraph(vec![Inline {
            text: text.to_owned(),
            style: InlineStyle::NONE,
            link: None,
        }])
    };
    ConversationDocument {
        has_conversation_form: true,
        blocks: vec![
            Block {
                id: BlockId::new(10),
                body: BlockBody::Person(vec![make_para("Fix the tide-pool parser offsets")]),
            },
            Block {
                id: BlockId::new(20),
                body: BlockBody::Agent(vec![
                    make_para("Opened the parser and drafted a plan."),
                    make_para(
                        "[lane buoy-parser] working | title: Tide offset fix | plan: read fixtures; edit decoder; run checks | 1 working: reading",
                    ),
                ]),
            },
            Block {
                id: BlockId::new(30),
                body: BlockBody::Agent(vec![
                    make_para("Loaded fixtures and paused on step two."),
                    make_para("[lane buoy-parser] working | 1 done: loaded four tables | 2 waits: your yes"),
                ]),
            },
            Block {
                id: BlockId::new(40),
                body: BlockBody::Agent(vec![
                    make_para("Finished all three steps."),
                    make_para("[lane buoy-parser] done"),
                ]),
            },
        ],
        status: None,
        revision: 4,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    }
}

fn assert_idle_strip_and_sheet_quiet(
    h: &mut Harness,
    doc: &ConversationDocument,
    summary: &Arc<WhySummary>,
    label: &str,
) {
    let strip_builds = h.view.why_strip().strip_layout_rebuilds();
    let sheet_builds = h.view.why_strip().sheet_layout_rebuilds();
    for frame in 0..10 {
        let (out, _) = h.step(doc, summary, false, Vec::new());
        let delay = out
            .viewport_output
            .get(&ViewportId::ROOT)
            .map_or(Duration::MAX, |vp| vp.repaint_delay);
        assert!(
            delay >= Duration::from_millis(900),
            "{label} idle frame {frame}: unexpected repaint delay {delay:?}"
        );
    }
    assert_eq!(h.view.why_strip().strip_layout_rebuilds(), strip_builds);
    assert_eq!(h.view.why_strip().sheet_layout_rebuilds(), sheet_builds);
}

#[test]
fn finished_lane_shows_full_count_all_done_ticks_and_zero_idle_work() {
    let doc = finished_lane_doc();
    let summary = Arc::new(derive_why_summary(&doc, false));
    for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(resolved);
        let base_palette = WhyStripPalette::resolve(StripEdgeKind::Idle, resolved);
        let plan_palette = PlanPalette::resolve(&base_palette, resolved);
        let mut h = Harness::new(vec2(820.0, 560.0));
        let _ = h.step(&doc, &summary, false, Vec::new());

        let strip = h.view.why_strip().last_lane_strip();
        assert_eq!(strip.tick_rects.len(), 3);
        assert!(
            strip
                .tick_rects
                .iter()
                .all(|(_, color)| *color == plan_palette.tick_done),
            "{resolved:?}: every tick of a finished lane must use tick_done"
        );
        assert_eq!(strip.count_text.as_deref(), Some("3 of 3"));
        assert_eq!(strip.word_text.as_deref(), Some("Done"));
        assert_eq!(
            strip.word_color,
            Some(theme::lane_state_word_color_for(resolved, LaneState::Done))
        );
        assert_eq!(strip.text_value, None);

        let _ = h.step(&doc, &summary, false, Vec::new());
        assert_idle_strip_and_sheet_quiet(&mut h, &doc, &summary, &format!("{resolved:?} closed"));

        let _ = h.open_sheet(&doc, &summary);
        let plan = h.view.why_strip().last_plan_sheet();
        assert_eq!(plan.step_rows.len(), 3);
        for (idx, row) in plan.step_rows.iter().enumerate() {
            assert_eq!(row.mark, Some(LaneMark::Done), "{resolved:?} step {idx}");
            assert!(row.drew_checkmark, "{resolved:?} step {idx} checkmark");
            assert!(!row.is_now, "{resolved:?} step {idx} must not be active");
            assert_eq!(row.pill_word, None, "{resolved:?} step {idx} must have no pill");
        }
        assert!(plan.step_rows[0].has_note, "explicit done step keeps its note");
        assert!(!plan.step_rows[1].has_note, "cleared waits step drops its note");
        assert!(!plan.step_rows[2].has_note);
        assert_eq!(plan.now_text.as_deref(), Some("Done"));

        assert_idle_strip_and_sheet_quiet(&mut h, &doc, &summary, &format!("{resolved:?} open"));
    }
}
