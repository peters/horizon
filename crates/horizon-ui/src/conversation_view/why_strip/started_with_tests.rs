//! Deterministic widget tests for the open-sheet `STARTED WITH` section.

use std::sync::Arc;
use std::time::Duration;

use egui::{
    Color32, Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2, ViewportId, pos2, vec2,
};
use horizon_conversation::{
    Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node, WhySummary, derive_why_summary,
};

use crate::test_egui::{DiscardTextures, with_theme};
use crate::theme::ResolvedTheme;

use super::{StripEdgeKind, WhyStripInput, WhyStripPalette, strip_height_for_body};
use crate::conversation_view::{BlockAlign, ConversationView, ConversationViewOptions, ScrollToBlock};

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

fn make_doc(blocks: Vec<Block>, revision: u64) -> ConversationDocument {
    ConversationDocument {
        has_conversation_form: !blocks.is_empty(),
        blocks,
        status: None,
        revision,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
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

fn build_session(prompts: &[&str]) -> (ConversationDocument, Arc<WhySummary>) {
    let mut blocks = Vec::new();
    for (idx, prompt) in prompts.iter().enumerate() {
        let base = ((idx as u64) + 1) * 10;
        blocks.push(person(base, prompt));
        blocks.push(agent(
            base + 5,
            &format!("Completed turn {} checks across tide-pool harbour stations.", idx + 1),
        ));
    }
    let doc = make_doc(blocks, 1);
    let summary = Arc::new(derive_why_summary(&doc, false));
    (doc, summary)
}

fn relative_luminance(color: Color32) -> f64 {
    let linear = |channel: u8| {
        let s = f64::from(channel) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
}

fn contrast_ratio(fg: Color32, bg: Color32) -> f64 {
    let l1 = relative_luminance(fg);
    let l2 = relative_luminance(bg);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

struct StartedWithHarness {
    ctx: Context,
    time: f64,
    view: ConversationView,
    size: Vec2,
    zoom: f32,
}

impl StartedWithHarness {
    fn new(size: Vec2) -> Self {
        Self {
            ctx: test_ctx(),
            time: 1.0,
            view: ConversationView::new(88),
            size,
            zoom: 1.0,
        }
    }

    fn step(
        &mut self,
        doc: &ConversationDocument,
        summary: &Arc<WhySummary>,
        started_with: Option<&str>,
        loaded_filter: impl Fn(BlockId) -> bool,
        events: Vec<Event>,
    ) -> (egui::FullOutput, Option<BlockId>) {
        self.time += 0.016;
        let screen = Rect::from_min_size(Pos2::ZERO, self.size);
        let raw = RawInput {
            screen_rect: Some(screen),
            time: Some(self.time),
            events,
            ..RawInput::default()
        };
        let mut jumped = None;
        let zoom = self.zoom;
        let out = self
            .ctx
            .run_ui(raw, |ui| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                    let body_rect = ui.available_rect_before_wrap();
                    let strip_h = strip_height_for_body(zoom, body_rect.height());
                    let strip_rect = Rect::from_min_max(
                        body_rect.min,
                        pos2(body_rect.max.x, (body_rect.min.y + strip_h).min(body_rect.max.y)),
                    );
                    let input = WhyStripInput {
                        id_salt: 88,
                        strip_rect,
                        body_rect,
                        list_bottom_y: body_rect.max.y,
                        summary,
                        doc_revision: doc.revision,
                        stream_epoch: 0,
                        agent_active: false,
                        zoom,
                        is_focused: true,
                        interactive: true,
                        pointer_interactive: true,
                        composer_has_focus: false,
                    };
                    let strip_out = self.view.why_strip_mut().show_strip_with_started_with(
                        ui,
                        &input,
                        started_with,
                        &loaded_filter,
                    );
                    let list_rect = Rect::from_min_max(pos2(body_rect.min.x, strip_rect.max.y), body_rect.max);
                    let opts = ConversationViewOptions {
                        zoom,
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
                    if let Some(block_id) = sheet_out.jump_to_block {
                        jumped = Some(block_id);
                        if self.view.scroll_to_block(block_id, BlockAlign::TopInset) == ScrollToBlock::Scheduled {
                            self.view.why_strip_mut().close();
                        }
                    }
                });
            })
            .discard_textures();
        (out, jumped)
    }

    fn click(
        &mut self,
        doc: &ConversationDocument,
        summary: &Arc<WhySummary>,
        started_with: Option<&str>,
        loaded_filter: impl Fn(BlockId) -> bool + Copy,
        pos: Pos2,
    ) -> (egui::FullOutput, Option<BlockId>) {
        let _ = self.step(
            doc,
            summary,
            started_with,
            loaded_filter,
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
        self.step(
            doc,
            summary,
            started_with,
            loaded_filter,
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        )
    }

    fn open_sheet(
        &mut self,
        doc: &ConversationDocument,
        summary: &Arc<WhySummary>,
        started_with: Option<&str>,
        loaded_filter: impl Fn(BlockId) -> bool + Copy,
    ) {
        let _ = self.step(doc, summary, started_with, loaded_filter, Vec::new());
        let center = self.view.why_strip().last_strip_rect().expect("strip rect").center();
        let _ = self.click(doc, summary, started_with, loaded_filter, center);
        assert!(self.view.why_strip().is_open(), "strip click must open sheet");
        let _ = self.step(doc, summary, started_with, loaded_filter, Vec::new());
    }
}

#[test]
fn section_visibility_earlier_dedup_and_empty_earlier_heading_omission() {
    let loaded_all = |_: BlockId| true;

    // 1. Standalone (goal not in summary): section shows as plain text, earlier list untouched.
    let (doc_four, sum_four) = build_session(&[
        "Inspect tide-pool buoy parser offsets",
        "Add autumn daylight transition fixture",
        "Check CSV export schema version two",
        "Run the full harbour verification suite",
    ]);
    let mut standalone_h = StartedWithHarness::new(vec2(740.0, 560.0));
    standalone_h.open_sheet(
        &doc_four,
        &sum_four,
        Some("Audit legacy sensor firmware calibration tables"),
        loaded_all,
    );
    let sw = standalone_h.view.why_strip().last_started_with_sheet();
    assert!(sw.visible, "standalone goal must show the section");
    assert_eq!(sw.link_block, None, "standalone section must have no link");
    assert_eq!(sw.jump_rect, None, "standalone section must have no Go label");
    assert_eq!(
        standalone_h.view.why_strip().last_earlier_rows().len(),
        3,
        "standalone goal must keep all earlier rows"
    );
    assert!(standalone_h.view.why_strip().last_earlier_heading_shown());

    // Clicking standalone section does nothing and leaves sheet open.
    let sw_center = sw.body_rect.expect("body rect").center();
    let (_, jumped) = standalone_h.click(
        &doc_four,
        &sum_four,
        Some("Audit legacy sensor firmware calibration tables"),
        loaded_all,
        sw_center,
    );
    assert_eq!(jumped, None);
    assert!(standalone_h.view.why_strip().is_open());

    // 2. Ask(i) in a 4-ask session: section shows as link to first block, earlier list omits it.
    let mut ask_h = StartedWithHarness::new(vec2(740.0, 560.0));
    ask_h.open_sheet(
        &doc_four,
        &sum_four,
        Some("Inspect tide-pool buoy parser offsets"),
        loaded_all,
    );
    let sw_ask = ask_h.view.why_strip().last_started_with_sheet();
    assert!(sw_ask.visible);
    assert_eq!(sw_ask.link_block, Some(BlockId::new(10)));
    assert!(sw_ask.jump_rect.is_some());
    let earlier_ids: Vec<BlockId> = ask_h
        .view
        .why_strip()
        .last_earlier_rows()
        .iter()
        .map(|(id, _, _)| *id)
        .collect();
    assert_eq!(
        earlier_ids,
        vec![BlockId::new(30), BlockId::new(20)],
        "promoted first message must be omitted from the earlier list"
    );
    assert!(ask_h.view.why_strip().last_earlier_heading_shown());

    // 3. Ask(1) in a 2-ask session: omitting the only earlier row also hides the earlier heading.
    let (doc_two, sum_two) = build_session(&[
        "Inspect tide-pool buoy parser offsets",
        "Run the full harbour verification suite",
    ]);
    let mut two_h = StartedWithHarness::new(vec2(740.0, 560.0));
    two_h.open_sheet(
        &doc_two,
        &sum_two,
        Some("Inspect tide-pool buoy parser offsets"),
        loaded_all,
    );
    assert!(two_h.view.why_strip().last_started_with_sheet().visible);
    assert_eq!(
        two_h.view.why_strip().last_started_with_sheet().link_block,
        Some(BlockId::new(10))
    );
    assert_eq!(two_h.view.why_strip().last_earlier_rows(), []);
    assert!(
        !two_h.view.why_strip().last_earlier_heading_shown(),
        "earlier heading must be omitted when no earlier rows remain"
    );

    // 4. Hidden when goal matches newest ask (1-ask session).
    let (doc_one, sum_one) = build_session(&["Inspect tide-pool buoy parser offsets"]);
    let mut one_h = StartedWithHarness::new(vec2(740.0, 560.0));
    one_h.open_sheet(
        &doc_one,
        &sum_one,
        Some("Inspect tide-pool buoy parser offsets"),
        loaded_all,
    );
    assert!(!one_h.view.why_strip().last_started_with_sheet().visible);
}

fn collect_sheet_tab_order(
    doc: &ConversationDocument,
    summary: &Arc<WhySummary>,
    goal_opt: Option<&str>,
    loaded_all: impl Fn(BlockId) -> bool,
) -> (Vec<BlockId>, bool) {
    let key_ev = |key: Key| {
        vec![Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]
    };
    let mut h = StartedWithHarness::new(vec2(740.0, 560.0));
    h.open_sheet(doc, summary, goal_opt, &loaded_all);
    let mut jumps = Vec::new();
    let mut saw_started_with_focus = false;
    for _ in 0..8 {
        let _ = h.step(doc, summary, goal_opt, &loaded_all, key_ev(Key::Tab));
        if h.view.why_strip().last_started_with_sheet().link_has_focus {
            saw_started_with_focus = true;
        }
        let (_, jumped) = h.step(doc, summary, goal_opt, &loaded_all, key_ev(Key::Enter));
        if let Some(block) = jumped {
            jumps.push(block);
            if jumps.len() == 4 {
                break;
            }
        }
        if !h.view.why_strip().is_open() {
            h.open_sheet(doc, summary, goal_opt, &loaded_all);
        }
    }
    (jumps, saw_started_with_focus)
}

#[test]
fn link_schedules_scroll_respects_loaded_mask_and_comes_first_in_keyboard_order() {
    let (doc, summary) = build_session(&[
        "Inspect tide-pool buoy parser offsets",
        "Add autumn daylight transition fixture",
        "Check CSV export schema version two",
        "Run the full harbour verification suite",
    ]);
    let goal = Some("Inspect tide-pool buoy parser offsets");
    let loaded_all = |id: BlockId| doc.blocks.iter().any(|b| b.id == id);

    // Clicking the link schedules scroll to BlockId(10) and closes the sheet.
    let mut click_h = StartedWithHarness::new(vec2(740.0, 560.0));
    click_h.open_sheet(&doc, &summary, goal, loaded_all);
    let link_center = click_h
        .view
        .why_strip()
        .last_started_with_sheet()
        .body_rect
        .expect("link rect")
        .center();
    let (out_hover, _) = click_h.step(&doc, &summary, goal, loaded_all, vec![Event::PointerMoved(link_center)]);
    assert_eq!(
        out_hover.platform_output.cursor_icon,
        egui::CursorIcon::PointingHand,
        "hovering loaded link must show pointing hand cursor"
    );
    let (_, jumped) = click_h.click(&doc, &summary, goal, loaded_all, link_center);
    assert_eq!(jumped, Some(BlockId::new(10)));
    assert!(
        !click_h.view.why_strip().is_open(),
        "activating the link must close the sheet"
    );

    let (order_with_link, saw_link_focus) = collect_sheet_tab_order(&doc, &summary, goal, loaded_all);
    assert!(saw_link_focus, "started-with link must receive keyboard focus");
    assert_eq!(
        order_with_link.first().copied(),
        Some(BlockId::new(10)),
        "started-with link must come first in sheet keyboard order; got {order_with_link:?}"
    );
    let (order_standalone, saw_standalone_focus) = collect_sheet_tab_order(
        &doc,
        &summary,
        Some("Unrelated earlier session goal outside summary"),
        loaded_all,
    );
    assert!(
        !saw_standalone_focus,
        "standalone started-with must not receive keyboard focus"
    );
    assert_eq!(
        order_standalone.first().copied(),
        Some(BlockId::new(40)),
        "standalone started-with must not enter keyboard order; got {order_standalone:?}"
    );

    // When BlockId(10) is NOT loaded, the link is absent and clicking does nothing.
    let unloaded_first = |id: BlockId| id != BlockId::new(10);
    let mut unloaded_h = StartedWithHarness::new(vec2(740.0, 560.0));
    unloaded_h.open_sheet(&doc, &summary, goal, unloaded_first);
    let sw_unloaded = unloaded_h.view.why_strip().last_started_with_sheet();
    assert!(sw_unloaded.visible);
    assert_eq!(sw_unloaded.link_block, None);
    assert_eq!(sw_unloaded.jump_rect, None);
    let pos = sw_unloaded.body_rect.expect("unloaded body rect").center();
    let (out_unloaded_hover, _) = unloaded_h.step(&doc, &summary, goal, unloaded_first, vec![Event::PointerMoved(pos)]);
    assert_ne!(
        out_unloaded_hover.platform_output.cursor_icon,
        egui::CursorIcon::PointingHand
    );
    let (_, unloaded_jumped) = unloaded_h.click(&doc, &summary, goal, unloaded_first, pos);
    assert_eq!(unloaded_jumped, None);
    assert!(unloaded_h.view.why_strip().is_open());
}

#[test]
fn text_wraps_to_at_most_two_lines_with_ellipsis_at_476_740_and_936_pt() {
    let (doc, summary) = build_session(&["Turn one baseline ask", "Turn two newest ask"]);
    let loaded_all = |_: BlockId| true;
    let long_goal = "Inspect the tide-pool buoy calibration table across every northern and southern harbour sensor station, verify midnight autumn daylight transition handling in src/parser.rs, compare both CSV and JSON export schemas for drift, and confirm all regression fixtures pass without warnings.";

    for width in [476.0_f32, 740.0, 936.0] {
        let mut h = StartedWithHarness::new(vec2(width, 560.0));
        h.open_sheet(&doc, &summary, Some(long_goal), loaded_all);
        let sw = h.view.why_strip().last_started_with_sheet();
        assert!(sw.visible, "width={width}");
        assert!(
            sw.row_count >= 1 && sw.row_count <= 2,
            "width={width}: expected 1..=2 rows, got {}",
            sw.row_count
        );
        if sw.elided {
            assert_eq!(sw.row_count, 2, "width={width}: elided text must fill 2 lines");
            assert!(
                sw.last_row_text.ends_with('\u{2026}'),
                "width={width}: elided second line must end with ellipsis, got {:?}",
                sw.last_row_text
            );
        } else {
            // At 936 pt, verify a longer goal still clamps at 2 lines with ellipsis.
            let longer = format!("{long_goal} {long_goal}");
            let _ = h.step(&doc, &summary, Some(&longer), loaded_all, Vec::new());
            let sw2 = h.view.why_strip().last_started_with_sheet();
            assert_eq!(sw2.row_count, 2, "width={width}: longer text must clamp at 2 lines");
            assert!(sw2.elided, "width={width}: longer text must elide");
            assert!(
                sw2.last_row_text.ends_with('\u{2026}'),
                "width={width}: elided second line must end with ellipsis, got {:?}",
                sw2.last_row_text
            );
        }
    }
}

#[test]
fn hidden_layout_is_identical_to_baseline_and_changed_goal_rebuilds_once() {
    let (doc, summary) = build_session(&[
        "Inspect tide-pool buoy parser offsets",
        "Add autumn daylight transition fixture",
        "Run the full harbour verification suite",
    ]);
    let loaded_all = |_: BlockId| true;

    // Baseline (None) vs Hidden (empty goal and goal matching newest ask).
    let mut base = StartedWithHarness::new(vec2(740.0, 560.0));
    base.open_sheet(&doc, &summary, None, loaded_all);
    let base_sheet_rect = base.view.why_strip().last_sheet_rect();
    let base_height = base.view.why_strip().last_sheet_content_height();
    let base_quote = base.view.why_strip().last_quote_box_rect();
    let base_go = base.view.why_strip().last_go_to_message_rect();
    let base_earlier = base.view.why_strip().last_earlier_rows().to_vec();

    for hidden_goal in [Some(""), Some("Run the full harbour verification suite")] {
        let mut h = StartedWithHarness::new(vec2(740.0, 560.0));
        h.open_sheet(&doc, &summary, hidden_goal, loaded_all);
        assert!(!h.view.why_strip().last_started_with_sheet().visible);
        assert_eq!(h.view.why_strip().last_sheet_rect(), base_sheet_rect);
        assert_eq!(
            h.view.why_strip().last_sheet_content_height().to_bits(),
            base_height.to_bits()
        );
        assert_eq!(h.view.why_strip().last_quote_box_rect(), base_quote);
        assert_eq!(h.view.why_strip().last_go_to_message_rect(), base_go);
        assert_eq!(h.view.why_strip().last_earlier_rows(), base_earlier.as_slice());
    }

    // Open with a goal, settle, verify 20 idle frames do 0 rebuilds and 0 repaints,
    // then change the goal and verify exactly 1 layout rebuild and 1 fingerprint recomputation.
    let mut cache_h = StartedWithHarness::new(vec2(740.0, 560.0));
    let goal_a = Some("Audit north pier tide sensor offsets");
    cache_h.open_sheet(&doc, &summary, goal_a, loaded_all);
    let _ = cache_h.step(&doc, &summary, goal_a, loaded_all, Vec::new());

    let sheet_builds_before = cache_h.view.why_strip().sheet_layout_rebuilds();
    let fp_before = cache_h.view.why_strip().started_with_fingerprint_recomputations();
    for step in 0..20 {
        let (out, _) = cache_h.step(&doc, &summary, goal_a, loaded_all, Vec::new());
        let delay = out
            .viewport_output
            .get(&ViewportId::ROOT)
            .map_or(Duration::MAX, |vp| vp.repaint_delay);
        assert_eq!(
            delay,
            Duration::MAX,
            "idle open sheet step {step} must request zero repaints"
        );
    }
    assert_eq!(cache_h.view.why_strip().sheet_layout_rebuilds(), sheet_builds_before);
    assert_eq!(
        cache_h.view.why_strip().started_with_fingerprint_recomputations(),
        fp_before
    );

    let goal_b = Some("Audit south pier tide sensor offsets");
    let _ = cache_h.step(&doc, &summary, goal_b, loaded_all, Vec::new());
    assert_eq!(
        cache_h.view.why_strip().sheet_layout_rebuilds(),
        sheet_builds_before + 1,
        "changed goal text must rebuild sheet layout exactly once"
    );
    assert_eq!(
        cache_h.view.why_strip().started_with_fingerprint_recomputations(),
        fp_before + 1,
        "changed goal text must recompute fingerprint exactly once"
    );

    // Subsequent steady frames with goal_b do zero additional rebuilds.
    let _ = cache_h.step(&doc, &summary, goal_b, loaded_all, Vec::new());
    let _ = cache_h.step(&doc, &summary, goal_b, loaded_all, Vec::new());
    assert_eq!(
        cache_h.view.why_strip().sheet_layout_rebuilds(),
        sheet_builds_before + 1
    );
    assert_eq!(
        cache_h.view.why_strip().started_with_fingerprint_recomputations(),
        fp_before + 1
    );
}

#[test]
fn started_with_text_contrast_passes_wcag_aa_in_both_themes() {
    for resolved_theme in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(resolved_theme);
        for edge_kind in [StripEdgeKind::Asking, StripEdgeKind::Working, StripEdgeKind::Idle] {
            let palette = WhyStripPalette::resolve(edge_kind, resolved_theme);
            let bg = palette.sheet_fill;
            let heading_ratio = contrast_ratio(palette.dim_label, bg);
            let body_ratio = contrast_ratio(palette.quote_text, bg);
            let accent_ratio = contrast_ratio(palette.accent, bg);
            assert!(
                heading_ratio >= 4.5,
                "{resolved_theme:?}/{edge_kind:?}: heading contrast {heading_ratio:.2} < 4.5"
            );
            assert!(
                body_ratio >= 4.5,
                "{resolved_theme:?}/{edge_kind:?}: body text contrast {body_ratio:.2} < 4.5"
            );
            assert!(
                accent_ratio >= 4.5,
                "{resolved_theme:?}/{edge_kind:?}: Go link contrast {accent_ratio:.2} < 4.5"
            );
        }
    }

    // Verify painted probe colours match the palette in both themes.
    let (doc, summary) = build_session(&[
        "Inspect tide-pool buoy parser offsets",
        "Run the full harbour verification suite",
    ]);
    for resolved_theme in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(resolved_theme);
        let mut h = StartedWithHarness::new(vec2(740.0, 560.0));
        h.open_sheet(
            &doc,
            &summary,
            Some("Inspect tide-pool buoy parser offsets"),
            |_: BlockId| true,
        );
        let palette = WhyStripPalette::resolve(StripEdgeKind::Idle, resolved_theme);
        let sw = h.view.why_strip().last_started_with_sheet();
        assert!(sw.visible);
        assert!(contrast_ratio(sw.text_color.expect("text color"), palette.sheet_fill) >= 4.5);
        assert!(contrast_ratio(sw.heading_color.expect("heading color"), palette.sheet_fill) >= 4.5);
    }
}
