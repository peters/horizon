//! UI harness tests for composer focus height, panel-height clamping,
//! draft-blur policy, transcript scroll anchor stability, press-release
//! button stability on Stop and Send, light/dark themes, and pointer-only
//! repaint quiescence.

use std::time::Duration;

use egui::{Event, ImeEvent, Modifiers, PointerButton, Pos2, RawInput, Rect, vec2};
use horizon_conversation::{
    AgentKind, AgentState, AssetRef, Block, BlockBody, BlockId, ComposerAction, ComposerAttachment,
    ConversationDocument, Inline, InlineStyle, Node, PermissionPrompt, PermissionPromptKind, PermissionPromptOption,
    Question, QuestionFocus, QuestionOption,
};

use super::super::focus_height::MAX_PANEL_HEIGHT_SHARE;
use super::super::{
    ComposerFrameLayout, ComposerLayoutInput, ComposerOutput, ComposerProps, ComposerWidgetState, FieldText, show,
};
use super::run_frame;
use crate::conversation_view::{ConversationView, ConversationViewOptions};
use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::ResolvedTheme;

pub(super) fn input_with_size(size: [f32; 2], events: Vec<Event>) -> RawInput {
    RawInput {
        focused: true,
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(size[0], size[1]))),
        events,
        ..RawInput::default()
    }
}

fn input_at(time: f64, size: [f32; 2], events: Vec<Event>) -> RawInput {
    RawInput {
        time: Some(time),
        focused: true,
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(size[0], size[1]))),
        events,
        ..RawInput::default()
    }
}

fn settle_frames(
    ctx: &egui::Context,
    clock: &mut f64,
    size: [f32; 2],
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
) -> (ComposerOutput, Duration) {
    let mut last = (ComposerOutput::default(), Duration::MAX);
    for _ in 0..4 {
        *clock += 0.25;
        last = run_frame_with_repaint(ctx, input_at(*clock, size, Vec::new()), state, props);
    }
    last
}

fn run_frame_with_repaint(
    ctx: &egui::Context,
    raw_input: RawInput,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
) -> (ComposerOutput, Duration) {
    let mut output = ComposerOutput::default();
    let full = ctx
        .run_ui(raw_input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                output = show(ui, state, props);
            });
        })
        .discard_textures();
    let delay = full
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .map_or(Duration::MAX, |vp| vp.repaint_delay);
    (output, delay)
}

pub(super) fn synthetic_doc(block_count: usize) -> ConversationDocument {
    let mut blocks = Vec::with_capacity(block_count);
    for idx in 0..block_count {
        let body = if idx % 2 == 0 {
            BlockBody::Person(vec![Node::Paragraph(vec![Inline {
                text: format!("Question {idx}: summarize the tide-pool parser state."),
                style: InlineStyle::NONE,
                link: None,
            }])])
        } else {
            BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
                text: format!(
                    "Answer {idx}: all parser checks in tide-pool pass with stable block IDs and bounded scrollback."
                ),
                style: InlineStyle::NONE,
                link: None,
            }])])
        };
        blocks.push(Block {
            id: BlockId(u64::try_from(idx + 1).expect("fits u64")),
            body,
        });
    }
    ConversationDocument {
        revision: 1,
        blocks,
        has_conversation_form: true,
        ..ConversationDocument::default()
    }
}

pub(super) fn find_shape_text_rect(shapes: &[egui::epaint::ClippedShape], needle: &str) -> Option<Rect> {
    fn walk(shape: &egui::Shape, needle: &str) -> Option<Rect> {
        match shape {
            egui::Shape::Text(text) if text.galley.text().contains(needle) => Some(text.visual_bounding_rect()),
            egui::Shape::Vec(inner) => inner.iter().find_map(|s| walk(s, needle)),
            _ => None,
        }
    }
    shapes.iter().find_map(|c| walk(&c.shape, needle))
}

fn rect_eq(a: Rect, b: Rect) -> bool {
    (a.min.x - b.min.x).abs() < 0.01
        && (a.min.y - b.min.y).abs() < 0.01
        && (a.max.x - b.max.x).abs() < 0.01
        && (a.max.y - b.max.y).abs() < 0.01
}

const TEST_BODY_SIZES: [f32; 2] = [15.0, 18.0];

fn assert_field_height(frame: &ComposerOutput, expected: f32, tag: &str, what: &str) {
    assert!(
        (frame.field_height - expected).abs() < 0.5,
        "{tag}: {what}: expected {expected}, got {}",
        frame.field_height
    );
}

#[test]
fn focus_in_focus_out_and_blur_with_draft_in_dark_and_light() {
    for body_size in TEST_BODY_SIZES {
        let field_text = FieldText::for_body_size(body_size, 1.0);
        let rest_h = field_text.line_height;
        let focused_min_h = 3.0 * field_text.line_height;
        for theme in [ResolvedTheme::Dark, ResolvedTheme::Light] {
            let _guard = with_theme(theme);
            let tag = format!("{theme:?} body={body_size}");
            let ctx = egui::Context::default();
            let mut clock = 0.0;
            let mut state = ComposerWidgetState::new();
            state.release_focus(&ctx);
            let mut props = ComposerProps::new("focus_in_out");
            props.active = false;
            props.panel_height = Some(800.0);
            props.field_text = field_text;

            // At rest (unfocused, empty): 1 line and zero repaint scheduled once settled.
            let (rest, rest_delay) = settle_frames(&ctx, &mut clock, [720.0, 800.0], &mut state, &props);
            assert_field_height(&rest, rest_h, &tag, "rest height");
            assert!(!rest.has_focus);
            assert!(!rest.is_scrolling);
            assert_eq!(rest_delay, Duration::MAX, "{theme:?}: idle unfocused must not repaint");

            // Focus in: grows immediately to 3 lines on the first focused frame (no animation loop).
            props.active = true;
            state.request_focus();
            clock += 0.25;
            let (focused, _) =
                run_frame_with_repaint(&ctx, input_at(clock, [720.0, 800.0], Vec::new()), &mut state, &props);
            assert!(focused.has_focus);
            assert_field_height(&focused, focused_min_h, &tag, "focus must grow empty field to 3 lines");
            let (_, focused_delay) = settle_frames(&ctx, &mut clock, [720.0, 800.0], &mut state, &props);
            assert!(
                !focused_delay.is_zero(),
                "{theme:?}: settled focused composer must not spin immediate repaints"
            );
            let rest_btn_h = rest.primary_button_rect.expect("rest btn").height();
            let focused_btn_h = focused.primary_button_rect.expect("focused btn").height();
            assert!(
                (rest_btn_h - focused_btn_h).abs() < 0.5,
                "{theme:?}: action row height must stay fixed"
            );

            // Focus out while empty: returns immediately to 1 line and stops repainting.
            state.release_focus(&ctx);
            props.active = false;
            clock += 0.25;
            let (blurred_now, _) =
                run_frame_with_repaint(&ctx, input_at(clock, [720.0, 800.0], Vec::new()), &mut state, &props);
            assert_field_height(&blurred_now, rest_h, &tag, "empty blur must return to 1 line");
            let (blurred_empty, empty_delay) = settle_frames(&ctx, &mut clock, [720.0, 800.0], &mut state, &props);
            assert!(!blurred_empty.has_focus);
            assert_eq!(empty_delay, Duration::MAX, "{theme:?}: settled blur must not repaint");

            // Focus in, write 1-line draft, then blur: keeps 3-line height until cleared.
            props.active = true;
            state.request_focus();
            state.draft.set_text("keep this draft").expect("valid");
            let (focused_draft, _) = settle_frames(&ctx, &mut clock, [720.0, 800.0], &mut state, &props);
            assert!(focused_draft.has_focus);
            assert_field_height(
                &focused_draft,
                focused_min_h,
                &tag,
                "focused 1-line draft must be 3 lines",
            );
            state.release_focus(&ctx);
            props.active = false;
            let (blurred_draft, draft_delay) = settle_frames(&ctx, &mut clock, [720.0, 800.0], &mut state, &props);
            assert!(!blurred_draft.has_focus);
            assert_field_height(
                &blurred_draft,
                focused_min_h,
                &tag,
                "blur with 1-line draft must keep 3 lines",
            );
            assert_eq!(
                draft_delay,
                Duration::MAX,
                "{theme:?}: blurred draft must settle with zero repaints"
            );

            // Blur with 5-line draft: keeps full 5-line height.
            state.draft.set_text("1\n2\n3\n4\n5").expect("valid");
            let (blurred_five, _) = settle_frames(&ctx, &mut clock, [720.0, 800.0], &mut state, &props);
            assert!(
                (blurred_five.field_height - 5.0 * field_text.line_height).abs() < 0.5,
                "{theme:?} body={body_size}: blur with 5-line draft must keep 5 lines, got {}",
                blurred_five.field_height
            );

            // Clear draft while unfocused: returns to 1 line.
            state.draft.text.clear();
            let (collapsed, collapsed_delay) = settle_frames(&ctx, &mut clock, [720.0, 800.0], &mut state, &props);
            assert_field_height(
                &collapsed,
                rest_h,
                &tag,
                "cleared unfocused field must return to 1 line",
            );
            assert_eq!(
                collapsed_delay,
                Duration::MAX,
                "{theme:?}: collapsed unfocused field must not repaint"
            );
        }
    }
}

#[test]
fn draft_grows_to_panel_share_and_eight_line_maximum_then_scrolls() {
    for body_size in TEST_BODY_SIZES {
        let field_text = FieldText::for_body_size(body_size, 1.0);
        let max_h = 8.0 * field_text.line_height;
        let ctx = egui::Context::default();
        let mut state = ComposerWidgetState::new();
        let mut props = ComposerProps::new("draft_max");
        props.panel_height = Some(800.0);
        props.field_text = field_text;

        // Tall panel (800 pt): 5 lines -> 5 * lh, 8 lines -> 8 * lh (not scrolling), 9 lines -> 8 * lh (scrolling).
        state.draft.set_text("1\n2\n3\n4\n5").expect("valid");
        let five = run_frame(&ctx, input_with_size([720.0, 800.0], Vec::new()), &mut state, &props);
        assert!((five.field_height - 5.0 * field_text.line_height).abs() < 0.5);
        assert!(!five.is_scrolling);

        let eight_lines = (1..=8).map(|n| format!("Line {n}")).collect::<Vec<_>>().join("\n");
        state.draft.set_text(eight_lines).expect("valid");
        let eight = run_frame(&ctx, input_with_size([720.0, 800.0], Vec::new()), &mut state, &props);
        assert!((eight.field_height - max_h).abs() < 0.5);
        assert!(!eight.is_scrolling);

        let nine_lines = (1..=9).map(|n| format!("Line {n}")).collect::<Vec<_>>().join("\n");
        state.draft.set_text(nine_lines).expect("valid");
        let nine = run_frame(&ctx, input_with_size([720.0, 800.0], Vec::new()), &mut state, &props);
        assert!((nine.field_height - max_h).abs() < 0.5);
        assert!(nine.is_scrolling, "body={body_size}: 9 lines on tall panel must scroll");

        // Medium panel sized so 30% share equals 5 lines; 6 lines scrolls.
        let five_lines_h = 5.0 * field_text.line_height;
        let medium_h = five_lines_h / MAX_PANEL_HEIGHT_SHARE;
        props.panel_height = Some(medium_h);
        state.draft.set_text("1\n2\n3\n4\n5").expect("valid");
        let med_five = run_frame(&ctx, input_with_size([720.0, medium_h], Vec::new()), &mut state, &props);
        assert!((med_five.field_height - five_lines_h).abs() < 0.5);
        assert!(!med_five.is_scrolling);

        state.draft.set_text("1\n2\n3\n4\n5\n6").expect("valid");
        let med_six = run_frame(&ctx, input_with_size([720.0, medium_h], Vec::new()), &mut state, &props);
        assert!((med_six.field_height - five_lines_h).abs() < 0.5);
        assert!(
            med_six.is_scrolling,
            "body={body_size}: 6 lines on medium panel must scroll"
        );
    }
}

#[test]
fn very_short_panel_clamps_focused_and_draft_height_safely() {
    for body_size in TEST_BODY_SIZES {
        let field_text = FieldText::for_body_size(body_size, 1.0);
        let rest_h = field_text.line_height;
        for theme in [ResolvedTheme::Dark, ResolvedTheme::Light] {
            let _guard = with_theme(theme);
            let ctx = egui::Context::default();
            let mut state = ComposerWidgetState::new();
            state.release_focus(&ctx);
            let mut props = ComposerProps::new("short_panel");
            props.active = false;
            props.panel_height = Some(140.0);
            props.field_text = field_text;

            let expected_cap = 140.0 * MAX_PANEL_HEIGHT_SHARE;
            let rest = run_frame(&ctx, input_with_size([500.0, 140.0], Vec::new()), &mut state, &props);
            assert!((rest.field_height - rest_h).abs() < 0.5);
            assert!(!rest.is_scrolling);

            props.active = true;
            state.request_focus();
            let focused = run_frame(&ctx, input_with_size([500.0, 140.0], Vec::new()), &mut state, &props);
            assert!(
                (focused.field_height - expected_cap).abs() < 0.5,
                "{theme:?} body={body_size}: short focused field must clamp to {expected_cap}, got {}",
                focused.field_height
            );
            assert!(focused.field_height < 3.0 * field_text.line_height);
            assert!(
                !focused.is_scrolling,
                "empty focused field on short panel must not scroll"
            );

            state.draft.set_text("1\n2\n3\n4\n5").expect("valid");
            let draft = run_frame(&ctx, input_with_size([500.0, 140.0], Vec::new()), &mut state, &props);
            assert!((draft.field_height - expected_cap).abs() < 0.5);
            assert!(draft.is_scrolling);

            // Degenerate tiny panel (40 pt) floors safely at 1 line.
            props.panel_height = Some(40.0);
            let tiny = run_frame(&ctx, input_with_size([500.0, 140.0], Vec::new()), &mut state, &props);
            assert!((tiny.field_height - rest_h).abs() < 0.5);
            assert!(tiny.is_scrolling);
        }
    }
}

pub(super) struct SplitFrameResult {
    pub(super) full: egui::FullOutput,
    pub(super) body_rect: Rect,
    pub(super) conv_rect: Rect,
    pub(super) comp_rect: Rect,
    pub(super) planned: ComposerFrameLayout,
    pub(super) reserved_h: f32,
    pub(super) actual_reserved: f32,
    pub(super) output: ComposerOutput,
    pub(super) repaint_delay: Duration,
}

pub(super) fn run_split_frame_with(
    ctx: &egui::Context,
    raw_input: RawInput,
    doc: &ConversationDocument,
    composer: &mut ComposerWidgetState,
    view: &mut ConversationView,
    props: &mut ComposerProps<'_>,
) -> SplitFrameResult {
    const TOP_GAP: f32 = 4.0;
    const BOTTOM_MARGIN: f32 = 12.0;

    let mut body_rect_out = Rect::NOTHING;
    let mut conv_rect_out = Rect::NOTHING;
    let mut comp_rect_out = Rect::NOTHING;
    let mut planned_out = None;
    let mut reserved_h_out = 0.0;
    let mut actual_reserved_out = 0.0;
    let mut output_out = ComposerOutput::default();
    let full = ctx
        .run_ui(raw_input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let body = ui.available_rect_before_wrap();
                body_rect_out = body;
                props.panel_height = Some(body.height());
                let planned = composer.plan_frame_layout(
                    ui,
                    ComposerLayoutInput {
                        id_salt: props.id_salt,
                        active: props.active,
                        enabled: props.process_life == horizon_core::AgentProcessLife::Alive,
                        panel_height: body.height(),
                        composer_width: body.width(),
                        file_drop_hovered: props.file_drop_hovered,
                        field_text: props.field_text,
                        outer_margin: TOP_GAP + BOTTOM_MARGIN,
                        card_open: props.card_open(),
                    },
                );
                let reserved_h = (planned.predicted_composer_height + TOP_GAP + BOTTOM_MARGIN).min(body.height());
                let split_y = (body.max.y - reserved_h).max(body.min.y);
                let conv_rect = Rect::from_min_max(body.min, egui::pos2(body.max.x, split_y));
                let comp_inner = Rect::from_min_max(
                    egui::pos2(body.min.x, split_y + TOP_GAP),
                    egui::pos2(body.max.x, (body.max.y - BOTTOM_MARGIN).max(split_y + TOP_GAP)),
                );
                conv_rect_out = conv_rect;
                let _ = ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(conv_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                    |ui| view.show(ui, doc, ConversationViewOptions::default()),
                );
                props.frame_layout = Some(planned);
                let out = ui
                    .scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(comp_inner)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| show(ui, composer, props),
                    )
                    .inner;
                props.frame_layout = None;
                let comp_rect = out.drop_rect.unwrap_or(comp_inner);
                let actual_reserved = (comp_rect.height() + TOP_GAP + BOTTOM_MARGIN).min(body.height());
                if composer.should_request_reservation_settle_repaint(reserved_h, actual_reserved) {
                    ui.ctx().request_repaint();
                }
                planned_out = Some(planned);
                reserved_h_out = reserved_h;
                actual_reserved_out = actual_reserved;
                comp_rect_out = comp_rect;
                output_out = out;
            });
        })
        .discard_textures();
    let repaint_delay = full
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .map_or(Duration::MAX, |vp| vp.repaint_delay);
    SplitFrameResult {
        full,
        body_rect: body_rect_out,
        conv_rect: conv_rect_out,
        comp_rect: comp_rect_out,
        planned: planned_out.expect("planned layout"),
        reserved_h: reserved_h_out,
        actual_reserved: actual_reserved_out,
        output: output_out,
        repaint_delay,
    }
}

fn run_split_frame(
    ctx: &egui::Context,
    doc: &ConversationDocument,
    composer: &mut ComposerWidgetState,
    view: &mut ConversationView,
    active: bool,
) -> (egui::FullOutput, Rect, Rect) {
    let mut props = ComposerProps::new("anchor_test");
    props.active = active;
    let res = run_split_frame_with(
        ctx,
        input_with_size([744.0, 560.0], Vec::new()),
        doc,
        composer,
        view,
        &mut props,
    );
    (res.full, res.conv_rect, res.comp_rect)
}

#[test]
fn scroll_anchor_keeps_last_row_visible_on_growth_and_pins_scrolled_up_offset() {
    for theme in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(theme);
        let ctx = egui::Context::default();
        let doc = synthetic_doc(40);
        let mut view = ConversationView::new(77);
        let mut composer = ComposerWidgetState::new();
        composer.release_focus(&ctx);

        // Settle at bottom in rest state.
        let mut last_full = None;
        let mut last_conv = Rect::NOTHING;
        for _ in 0..4 {
            let (full, conv_rect, _) = run_split_frame(&ctx, &doc, &mut composer, &mut view, false);
            last_full = Some(full);
            last_conv = conv_rect;
        }
        assert!(view.is_following_tail());
        let last_row_rest =
            find_shape_text_rect(&last_full.expect("full").shapes, "Answer 39").expect("last row visible at rest");
        assert!(last_row_rest.max.y <= last_conv.max.y + 1.0);

        // Focus composer: the height does not change and the last row stays visible and anchored to bottom.
        composer.request_focus();
        let (full_focus, conv_focus, comp_focus) = run_split_frame(&ctx, &doc, &mut composer, &mut view, true);
        assert!(
            view.is_following_tail(),
            "{theme:?}: follow-tail must stay active on focus"
        );
        let last_row_focus =
            find_shape_text_rect(&full_focus.shapes, "Answer 39").expect("last row must stay visible on focus frame");
        assert!(
            last_row_focus.max.y <= conv_focus.max.y + 1.0 && last_row_focus.max.y <= comp_focus.min.y + 1.0,
            "{theme:?}: last row ({last_row_focus:?}) must stay above grown composer ({comp_focus:?})"
        );
        assert!(
            (conv_focus.max.y - last_row_focus.max.y).abs() < 40.0,
            "{theme:?}: last row must remain anchored near bottom of transcript"
        );

        // Grow draft to 8 lines (maximum): last row still stays visible above composer.
        let eight = (1..=8)
            .map(|n| format!("Draft line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        composer.draft.set_text(eight).expect("valid");
        let _ = run_split_frame(&ctx, &doc, &mut composer, &mut view, true);
        let (full_max, conv_max, comp_max) = run_split_frame(&ctx, &doc, &mut composer, &mut view, true);
        assert!(
            view.is_following_tail(),
            "{theme:?}: follow-tail must stay active at max height"
        );
        let last_row_max = find_shape_text_rect(&full_max.shapes, "Answer 39")
            .expect("last row must stay visible at max composer height");
        assert!(
            last_row_max.max.y <= conv_max.max.y + 1.0 && last_row_max.max.y <= comp_max.min.y + 1.0,
            "{theme:?}: last row ({last_row_max:?}) must stay above max-height composer ({comp_max:?})"
        );

        // Scrolled-up mode: clearing draft and blurring/re-focusing must not jump scroll offset.
        composer.draft.text.clear();
        let _ = run_split_frame(&ctx, &doc, &mut composer, &mut view, true);
        view.set_scroll_offset_y(180.0);
        for _ in 0..4 {
            let _ = run_split_frame(&ctx, &doc, &mut composer, &mut view, true);
        }
        assert!(!view.is_following_tail());
        let offset_before = view.scroll_offset_y();

        composer.release_focus(&ctx);
        for _ in 0..3 {
            let _ = run_split_frame(&ctx, &doc, &mut composer, &mut view, false);
        }
        assert!(!view.is_following_tail());
        assert!((view.scroll_offset_y() - offset_before).abs() < 1.0);

        composer.request_focus();
        for _ in 0..3 {
            let _ = run_split_frame(&ctx, &doc, &mut composer, &mut view, true);
        }
        assert!(!view.is_following_tail());
        assert!((view.scroll_offset_y() - offset_before).abs() < 1.0);
    }
}

fn assert_press_hold_release_fixed(
    ctx: &egui::Context,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    label: &str,
) -> ComposerOutput {
    let before = run_frame(ctx, input_with_size([720.0, 600.0], Vec::new()), state, props);
    let rect_before = before.primary_button_rect.expect("primary button rect");
    let pos = rect_before.center();
    let phases: [(&str, Vec<Event>); 3] = [
        (
            "press",
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        ),
        ("hold", vec![Event::PointerMoved(pos)]),
        (
            "release",
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
        ),
    ];
    let mut last = before.clone();
    for (phase, events) in phases {
        last = run_frame(ctx, input_with_size([720.0, 600.0], events), state, props);
        let rect_now = last.primary_button_rect.expect("primary button rect");
        assert!(
            rect_eq(rect_before, rect_now),
            "{label}: button moved on {phase}: {rect_before:?} -> {rect_now:?}"
        );
        assert!(
            (last.field_height - before.field_height).abs() < 0.01,
            "{label}: field height changed on {phase}: {} -> {}",
            before.field_height,
            last.field_height
        );
    }
    last
}

#[test]
fn press_release_on_stop_and_send_never_moves_control_mid_click() {
    for theme in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(theme);

        // 1. Stop button: focused empty AND unfocused empty across separate press, hold, release frames.
        for start_focused in [true, false] {
            let ctx = egui::Context::default();
            let mut state = ComposerWidgetState::new();
            if !start_focused {
                state.release_focus(&ctx);
            }
            let mut props = ComposerProps::new("stop_press_release");
            props.agent_kind = Some(AgentKind::Claude);
            props.agent_state = AgentState::Working;
            props.active = start_focused;
            props.panel_height = Some(600.0);

            let release = assert_press_hold_release_fixed(
                &ctx,
                &mut state,
                &props,
                &format!("{theme:?} Stop focused={start_focused}"),
            );
            assert_eq!(release.actions, vec![ComposerAction::Interrupt]);
            assert_eq!(release.has_focus, start_focused);
        }

        // 2. Send button: focused and unfocused, with 1-line text draft AND attachment-only empty-text draft.
        for start_focused in [true, false] {
            for attachment_only in [false, true] {
                let ctx = egui::Context::default();
                let mut state = ComposerWidgetState::new();
                if attachment_only {
                    state
                        .draft
                        .push_attachment(ComposerAttachment {
                            asset: AssetRef::new("/home/demo/tide.png"),
                            name: "tide.png".to_owned(),
                            byte_size: 1024,
                            is_image: true,
                            upload_percent: None,
                        })
                        .expect("valid attachment");
                } else {
                    state.draft.set_text("Check harbour log").expect("valid");
                }
                if !start_focused {
                    state.release_focus(&ctx);
                }
                let mut props = ComposerProps::new("send_press_release");
                props.agent_kind = Some(AgentKind::Claude);
                props.agent_state = AgentState::Idle;
                props.active = start_focused;
                props.panel_height = Some(600.0);

                let release = assert_press_hold_release_fixed(
                    &ctx,
                    &mut state,
                    &props,
                    &format!("{theme:?} Send focused={start_focused} att_only={attachment_only}"),
                );
                assert!(
                    matches!(release.actions.as_slice(), [ComposerAction::Submit { .. }]),
                    "{theme:?} Send (focused={start_focused}, att_only={attachment_only}): expected submit, got {:?}",
                    release.actions
                );
                assert_eq!(release.has_focus, start_focused);

                // After release, focused empty composer stays at 3 lines; unfocused returns to 1 line.
                let after = run_frame(&ctx, input_with_size([720.0, 600.0], Vec::new()), &mut state, &props);
                let expected_after = if start_focused {
                    3.0 * props.field_text.line_height
                } else {
                    props.field_text.line_height
                };
                assert!((after.field_height - expected_after).abs() < 0.5);
            }
        }
    }
}

#[test]
fn pointer_move_over_composer_does_no_reshaping_and_requests_no_repaint() {
    let ctx = egui::Context::default();
    let mut clock = 0.0;
    let mut state = ComposerWidgetState::new();
    state
        .draft
        .set_text("Line 1\nLine 2\nLine 3\nLine 4\nLine 5")
        .expect("valid");
    state.release_focus(&ctx);
    let mut props = ComposerProps::new("pointer_budget");
    props.active = false;
    props.panel_height = Some(600.0);

    // Warm up cache and settle initial ScrollArea layout pass.
    let (warm, warm_delay) = settle_frames(&ctx, &mut clock, [720.0, 600.0], &mut state, &props);
    assert_eq!(warm_delay, Duration::MAX, "warmed unfocused composer must settle idle");
    let comp_rect = warm.drop_rect.expect("composer rect");
    let measures_before = state.line_measure_count();
    assert_eq!(measures_before, 1, "draft should be measured exactly once on warm-up");

    // Sweep pointer across the composer text field (above action-row buttons).
    for step in 0..12 {
        clock += 0.25;
        let frac = f32::from(u8::try_from(step).expect("<= 12")) / 11.0;
        let pos = Pos2::new(comp_rect.left() + comp_rect.width() * frac, comp_rect.top() + 24.0);
        let _ = run_frame_with_repaint(
            &ctx,
            input_at(clock, [720.0, 600.0], vec![Event::PointerMoved(pos)]),
            &mut state,
            &props,
        );
    }
    assert_eq!(
        state.line_measure_count(),
        measures_before,
        "pointer-only frames must reuse cached draft line count without re-shaping"
    );

    // Once pointer stops moving over the composer, zero repaints are requested.
    let (_, after_sweep_delay) = settle_frames(&ctx, &mut clock, [720.0, 600.0], &mut state, &props);
    assert_eq!(
        after_sweep_delay,
        Duration::MAX,
        "composer must return to zero repaints once pointer stops"
    );
    for _ in 0..6 {
        clock += 0.5;
        let (_, idle_delay) =
            run_frame_with_repaint(&ctx, input_at(clock, [720.0, 600.0], Vec::new()), &mut state, &props);
        assert_eq!(idle_delay, Duration::MAX, "idle composer must never repaint");
    }
}

struct SplitHarness {
    ctx: egui::Context,
    doc: ConversationDocument,
    view: ConversationView,
    composer: ComposerWidgetState,
    clock: f64,
}

impl SplitHarness {
    fn new(seed: u64, blocks: usize) -> Self {
        Self {
            ctx: egui::Context::default(),
            doc: synthetic_doc(blocks),
            view: ConversationView::new(seed),
            // Fresh state keeps `wants_initial_focus == true`; never calls `release_focus`.
            composer: ComposerWidgetState::new(),
            clock: 0.0,
        }
    }

    fn step(&mut self, size: [f32; 2], events: Vec<Event>, props: &mut ComposerProps<'_>) -> SplitFrameResult {
        self.clock += 0.25;
        run_split_frame_with(
            &self.ctx,
            input_at(self.clock, size, events),
            &self.doc,
            &mut self.composer,
            &mut self.view,
            props,
        )
    }

    fn step_inactive(&mut self, size: [f32; 2], props: &mut ComposerProps<'_>) -> SplitFrameResult {
        self.clock += 0.25;
        let mut raw = input_at(self.clock, size, Vec::new());
        raw.focused = false;
        run_split_frame_with(&self.ctx, raw, &self.doc, &mut self.composer, &mut self.view, props)
    }
    fn settle_view(&mut self, size: [f32; 2], props: &mut ComposerProps<'_>) -> SplitFrameResult {
        let mut last = self.step(size, Vec::new(), props);
        for _ in 0..8 {
            if last.repaint_delay == Duration::MAX {
                break;
            }
            last = self.step(size, Vec::new(), props);
        }
        last
    }
}

#[test]
fn unfocused_pending_focus_request_has_stable_split_and_zero_repaints_over_sixty_frames() {
    for body_size in TEST_BODY_SIZES {
        let field_text = FieldText::for_body_size(body_size, 1.0);
        let rest_h = field_text.line_height;
        let mut h = SplitHarness::new(101, 20);
        assert!(h.composer.wants_focus());
        let mut props = ComposerProps::new("pending_unfocused");
        props.active = false;
        props.field_text = field_text;

        let first = h.step([744.0, 560.0], Vec::new(), &mut props);
        assert!(h.composer.wants_focus() && !first.output.has_focus);
        assert!((first.planned.field.height - rest_h).abs() < 0.01);
        assert!((first.output.field_height - first.planned.field.height).abs() < 0.01);
        assert!((first.actual_reserved - first.reserved_h).abs() < 0.5);
        assert!((first.body_rect.max.y - first.comp_rect.max.y - 12.0).abs() < 0.5);

        // Let ConversationView finish measuring initial blocks, then assert 60 zero-repaint idle frames.
        let settled = h.settle_view([744.0, 560.0], &mut props);
        assert_eq!(settled.repaint_delay, Duration::MAX, "view must settle within 8 frames");
        for frame_idx in 0..60 {
            let res = h.step([744.0, 560.0], Vec::new(), &mut props);
            assert!(h.composer.wants_focus() && !res.output.has_focus);
            assert!((res.planned.field.height - rest_h).abs() < 0.01);
            assert!((res.output.field_height - res.planned.field.height).abs() < 0.01);
            assert!((res.actual_reserved - res.reserved_h).abs() < 0.5);
            assert!(rect_eq(res.conv_rect, settled.conv_rect), "split moved on {frame_idx}");
            assert!(rect_eq(res.comp_rect, settled.comp_rect), "comp moved on {frame_idx}");
            assert_eq!(
                res.repaint_delay,
                Duration::MAX,
                "idle repaint on frame {frame_idx}: causes={:?}",
                h.ctx.repaint_causes()
            );
        }
        assert_eq!(h.composer.reservation_settle_repaint_count(), 0);
        assert_eq!(h.composer.field_settle_repaint_count(), 0);
    }
}

fn assert_card_and_overlay_transitions(h: &mut SplitHarness) {
    let mut props = ComposerProps::new("inputs_parity");
    props.active = false;
    let overlay = PermissionPrompt {
        kind: PermissionPromptKind::AgentOverlay,
        title: "Select model".to_owned(),
        target: None,
        environment: None,
        code: None,
        description: None,
        fields: Vec::new(),
        options: Vec::new(),
        default_option: None,
    };
    let perm = PermissionPrompt {
        kind: PermissionPromptKind::Command,
        title: "Bash command".to_owned(),
        description: Some("Inspect tide logs".to_owned()),
        options: vec![PermissionPromptOption {
            key: "1".to_owned(),
            send_bytes: b"1".to_vec(),
            label: "Yes".to_owned(),
            is_default: true,
        }],
        default_option: Some(0),
        ..overlay.clone()
    };
    let question = Question {
        title: "Choose format".to_owned(),
        prompt: Some("Select one output format.".to_owned()),
        options: vec![QuestionOption {
            label: "Summary".to_owned(),
            description: None,
            selected: false,
        }],
        multi_select: false,
        tabs: Vec::new(),
        active_tab: None,
        review: Vec::new(),
        allow_free_text: false,
        focus: QuestionFocus::Choice,
        cursor: None,
    };
    for (label, agent_state, p_opt, q_opt) in [
        ("model overlay", AgentState::Idle, Some(&overlay), None),
        ("permission card", AgentState::Idle, Some(&perm), None),
        ("question card", AgentState::Asking, None, Some(&question)),
        ("card closed", AgentState::Idle, None, None),
    ] {
        let before = h.composer.reservation_settle_repaint_count();
        props.agent_state = agent_state;
        props.permission_prompt = p_opt;
        props.question = q_opt;
        let _ = h.step([640.0, 560.0], Vec::new(), &mut props);
        let after_one = h.composer.reservation_settle_repaint_count();
        assert!(after_one - before <= 1, "{label}: >1 reservation settle");
        let settled = h.settle_view([640.0, 560.0], &mut props);
        assert_eq!(settled.repaint_delay, Duration::MAX, "{label}: view failed to settle");
        for idle_idx in 0..10 {
            let idle = h.step([640.0, 560.0], Vec::new(), &mut props);
            assert!((idle.output.field_height - idle.planned.field.height).abs() < 0.01);
            assert!((idle.actual_reserved - idle.reserved_h).abs() < 0.5);
            assert_eq!(
                idle.repaint_delay,
                Duration::MAX,
                "{label}: idle repaint {idle_idx}: causes={:?}",
                h.ctx.repaint_causes()
            );
        }
        assert_eq!(h.composer.reservation_settle_repaint_count(), after_one);
    }
}

#[test]
fn wrapped_lines_ime_preedit_attachments_and_cards_agree_same_frame_and_bound_repaints() {
    let mut h = SplitHarness::new(102, 12);
    let mut props = ComposerProps::new("inputs_parity");
    props.active = false;

    // 1. Wrapped long paragraph across width changes: predicted == rendered in the SAME frame.
    h.composer
        .draft
        .set_text("Harbour tide measurement station report with many words that wrap across multiple visual lines when the panel narrows significantly.")
        .expect("valid");
    for width in [300.0_f32, 700.0, 220.0, 540.0] {
        let res = h.step([width, 560.0], Vec::new(), &mut props);
        assert!((res.output.field_height - res.planned.field.height).abs() < 0.01);
        assert!((res.actual_reserved - res.reserved_h).abs() < 0.5, "width={width}");
    }
    assert_eq!(h.composer.reservation_settle_repaint_count(), 0);

    // 2. Attachment tray add, multi-row wrap, and remove: predicted == rendered in the SAME frame.
    h.composer.draft.text.clear();
    for idx in 0..5 {
        h.composer
            .draft
            .push_attachment(ComposerAttachment {
                asset: AssetRef::new(format!("/home/demo/img-{idx}.png")),
                name: format!("img-{idx}.png"),
                byte_size: 2048,
                is_image: true,
                upload_percent: None,
            })
            .expect("valid attachment");
        let res = h.step([260.0, 560.0], Vec::new(), &mut props);
        assert!((res.actual_reserved - res.reserved_h).abs() < 0.5, "att={}", idx + 1);
    }
    h.composer.draft.attachments.clear();
    let cleared = h.step([260.0, 560.0], Vec::new(), &mut props);
    assert!((cleared.actual_reserved - cleared.reserved_h).abs() < 0.5);
    assert_eq!(h.composer.reservation_settle_repaint_count(), 0);

    // 3. Card & AgentOverlay (model picker) transitions: at most ONE bounded settle repaint, then 0 idle repaints.
    assert_card_and_overlay_transitions(&mut h);

    // 4. Non-live / exited panel with `active = true` and pending focus stays at 1 line with zero idle repaints.
    props.agent_state = AgentState::Idle;
    props.permission_prompt = None;
    props.question = None;
    props.active = true;
    props.process_life = horizon_core::AgentProcessLife::Ended;
    let exited_before = h.composer.reservation_settle_repaint_count();
    let rest_h = props.field_text.line_height;
    let three_lines_h = 3.0 * props.field_text.line_height;
    for idx in 0..10 {
        let exited = h.step([640.0, 560.0], Vec::new(), &mut props);
        assert!((exited.output.field_height - rest_h).abs() < 0.01);
        assert!((exited.output.field_height - exited.planned.field.height).abs() < 0.01);
        assert!((exited.actual_reserved - exited.reserved_h).abs() < 0.5);
        assert_eq!(exited.repaint_delay, Duration::MAX, "exited idle repaint on {idx}");
    }
    assert_eq!(h.composer.reservation_settle_repaint_count(), exited_before);

    // 5. IME preedit wrapping past 3 lines on an active focused composer settles in 1 frame and stays idle.
    props.process_life = horizon_core::AgentProcessLife::Alive;
    let _ = h.step([280.0, 560.0], Vec::new(), &mut props);
    let long_preedit = "日本語入力の折り返しテスト文字列を長く入力して四行以上になることを確認します。".repeat(3);
    let field_before = h.composer.field_settle_repaint_count();
    let preedit_ev = vec![Event::Ime(ImeEvent::Preedit {
        text: long_preedit,
        active_range_chars: None,
    })];
    let preedit_frame = h.step([280.0, 560.0], preedit_ev, &mut props);
    assert!((preedit_frame.actual_reserved - preedit_frame.reserved_h).abs() < 0.5);
    assert!(h.composer.field_settle_repaint_count() - field_before <= 1);
    let grown = h.step([280.0, 560.0], Vec::new(), &mut props);
    assert!(grown.output.field_height > three_lines_h);
    assert!((grown.output.field_height - grown.planned.field.height).abs() < 0.01);
    assert!((grown.actual_reserved - grown.reserved_h).abs() < 0.5);
    let settles_settled = h.composer.field_settle_repaint_count();
    for _ in 0..10 {
        assert_eq!(h.step_inactive([280.0, 560.0], &mut props).repaint_delay, Duration::MAX);
    }
    assert_eq!(h.composer.field_settle_repaint_count(), settles_settled);
}
