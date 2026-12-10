//! UI harness tests for composer focus height, panel-height clamping,
//! draft-blur policy, transcript scroll anchor stability, press-release
//! button stability on Stop and Send, light/dark themes, and pointer-only
//! repaint quiescence.

use std::time::Duration;

use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, vec2};
use horizon_conversation::{
    AgentKind, AgentState, AssetRef, Block, BlockBody, BlockId, ComposerAction, ComposerAttachment,
    ConversationDocument, Inline, InlineStyle, Node,
};

use super::super::focus_height::{
    FIELD_LINE_HEIGHT, FOCUSED_MIN_FIELD_HEIGHT, MAX_FIELD_HEIGHT, MAX_PANEL_HEIGHT_SHARE, REST_FIELD_HEIGHT,
};
use super::super::{ComposerOutput, ComposerProps, ComposerWidgetState, show};
use super::run_frame;
use crate::conversation_view::{ConversationView, ConversationViewOptions};
use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::ResolvedTheme;

fn input_with_size(size: [f32; 2], events: Vec<Event>) -> RawInput {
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

fn synthetic_doc(block_count: usize) -> ConversationDocument {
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
        status: None,
        permission_prompt: None,
        has_conversation_form: true,
        agent_sent_files: Vec::new(),
    }
}

fn find_shape_text_rect(shapes: &[egui::epaint::ClippedShape], needle: &str) -> Option<Rect> {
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

#[test]
fn focus_in_focus_out_and_blur_with_draft_in_dark_and_light() {
    for theme in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(theme);
        let ctx = egui::Context::default();
        let mut clock = 0.0;
        let mut state = ComposerWidgetState::new();
        state.release_focus(&ctx);
        let mut props = ComposerProps::new("focus_in_out");
        props.active = false;
        props.panel_height = Some(600.0);

        // At rest (unfocused, empty): 1 line and zero repaint scheduled once settled.
        let (rest, rest_delay) = settle_frames(&ctx, &mut clock, [720.0, 600.0], &mut state, &props);
        assert!(
            (rest.field_height - REST_FIELD_HEIGHT).abs() < 0.5,
            "{theme:?}: expected rest height {REST_FIELD_HEIGHT}, got {}",
            rest.field_height
        );
        assert!(!rest.has_focus);
        assert!(!rest.is_scrolling);
        assert_eq!(rest_delay, Duration::MAX, "{theme:?}: idle unfocused must not repaint");

        // Focus in: grows immediately to 3 lines on the first focused frame (no animation loop).
        props.active = true;
        state.request_focus();
        clock += 0.25;
        let (focused, _) =
            run_frame_with_repaint(&ctx, input_at(clock, [720.0, 600.0], Vec::new()), &mut state, &props);
        assert!(focused.has_focus);
        assert!(
            (focused.field_height - FOCUSED_MIN_FIELD_HEIGHT).abs() < 0.5,
            "{theme:?}: expected focused min {FOCUSED_MIN_FIELD_HEIGHT}, got {}",
            focused.field_height
        );
        let (_, focused_delay) = settle_frames(&ctx, &mut clock, [720.0, 600.0], &mut state, &props);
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
            run_frame_with_repaint(&ctx, input_at(clock, [720.0, 600.0], Vec::new()), &mut state, &props);
        assert!(
            (blurred_now.field_height - REST_FIELD_HEIGHT).abs() < 0.5,
            "{theme:?}: empty blur must return immediately to 1 line, got {}",
            blurred_now.field_height
        );
        let (blurred_empty, empty_delay) = settle_frames(&ctx, &mut clock, [720.0, 600.0], &mut state, &props);
        assert!(!blurred_empty.has_focus);
        assert_eq!(empty_delay, Duration::MAX, "{theme:?}: settled blur must not repaint");

        // Focus in, write 1-line draft, then blur: keeps grown 3-line height.
        props.active = true;
        state.request_focus();
        state.draft.set_text("keep this draft").expect("valid");
        let _ = settle_frames(&ctx, &mut clock, [720.0, 600.0], &mut state, &props);
        state.release_focus(&ctx);
        props.active = false;
        let (blurred_draft, draft_delay) = settle_frames(&ctx, &mut clock, [720.0, 600.0], &mut state, &props);
        assert!(!blurred_draft.has_focus);
        assert!(
            (blurred_draft.field_height - FOCUSED_MIN_FIELD_HEIGHT).abs() < 0.5,
            "{theme:?}: blur with 1-line draft must keep grown height {FOCUSED_MIN_FIELD_HEIGHT}, got {}",
            blurred_draft.field_height
        );
        assert_eq!(
            draft_delay,
            Duration::MAX,
            "{theme:?}: blurred draft must settle with zero repaints"
        );

        // Blur with 5-line draft: keeps full 5-line height.
        state.draft.set_text("1\n2\n3\n4\n5").expect("valid");
        let (blurred_five, _) = settle_frames(&ctx, &mut clock, [720.0, 600.0], &mut state, &props);
        assert!(
            (blurred_five.field_height - 5.0 * FIELD_LINE_HEIGHT).abs() < 0.5,
            "{theme:?}: blur with 5-line draft must keep 5 lines, got {}",
            blurred_five.field_height
        );

        // Clear draft while unfocused: collapses back to 1 line.
        state.draft.text.clear();
        let (collapsed, collapsed_delay) = settle_frames(&ctx, &mut clock, [720.0, 600.0], &mut state, &props);
        assert!(
            (collapsed.field_height - REST_FIELD_HEIGHT).abs() < 0.5,
            "{theme:?}: cleared unfocused field must return to 1 line, got {}",
            collapsed.field_height
        );
        assert_eq!(
            collapsed_delay,
            Duration::MAX,
            "{theme:?}: collapsed unfocused field must not repaint"
        );
    }
}

#[test]
fn draft_grows_to_panel_share_and_eight_line_maximum_then_scrolls() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let mut props = ComposerProps::new("draft_max");
    props.panel_height = Some(600.0);

    // Tall panel: 5 lines -> 105 pt, 8 lines -> 168 pt (not scrolling), 9 lines -> 168 pt (scrolling).
    state.draft.set_text("1\n2\n3\n4\n5").expect("valid");
    let five = run_frame(&ctx, input_with_size([720.0, 600.0], Vec::new()), &mut state, &props);
    assert!((five.field_height - 5.0 * FIELD_LINE_HEIGHT).abs() < 0.5);
    assert!(!five.is_scrolling);

    let eight_lines = (1..=8).map(|n| format!("Line {n}")).collect::<Vec<_>>().join("\n");
    state.draft.set_text(eight_lines).expect("valid");
    let eight = run_frame(&ctx, input_with_size([720.0, 600.0], Vec::new()), &mut state, &props);
    assert!((eight.field_height - MAX_FIELD_HEIGHT).abs() < 0.5);
    assert!(!eight.is_scrolling);

    let nine_lines = (1..=9).map(|n| format!("Line {n}")).collect::<Vec<_>>().join("\n");
    state.draft.set_text(nine_lines).expect("valid");
    let nine = run_frame(&ctx, input_with_size([720.0, 600.0], Vec::new()), &mut state, &props);
    assert!((nine.field_height - MAX_FIELD_HEIGHT).abs() < 0.5);
    assert!(nine.is_scrolling, "9 lines on tall panel must scroll");

    // Medium panel (350 pt): capped at 30% (105 pt = 5 lines); 6 lines scrolls.
    props.panel_height = Some(350.0);
    state.draft.set_text("1\n2\n3\n4\n5").expect("valid");
    let med_five = run_frame(&ctx, input_with_size([720.0, 350.0], Vec::new()), &mut state, &props);
    assert!((med_five.field_height - 350.0 * MAX_PANEL_HEIGHT_SHARE).abs() < 0.5);
    assert!(!med_five.is_scrolling);

    state.draft.set_text("1\n2\n3\n4\n5\n6").expect("valid");
    let med_six = run_frame(&ctx, input_with_size([720.0, 350.0], Vec::new()), &mut state, &props);
    assert!((med_six.field_height - 350.0 * MAX_PANEL_HEIGHT_SHARE).abs() < 0.5);
    assert!(med_six.is_scrolling, "6 lines on 350 pt panel must scroll");
}

#[test]
fn very_short_panel_clamps_focused_and_draft_height_safely() {
    for theme in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(theme);
        let ctx = egui::Context::default();
        let mut state = ComposerWidgetState::new();
        state.release_focus(&ctx);
        let mut props = ComposerProps::new("short_panel");
        props.active = false;
        props.panel_height = Some(140.0);

        let expected_cap = 140.0 * MAX_PANEL_HEIGHT_SHARE; // 42.0 < 63.0 focused min
        let rest = run_frame(&ctx, input_with_size([500.0, 140.0], Vec::new()), &mut state, &props);
        assert!((rest.field_height - REST_FIELD_HEIGHT).abs() < 0.5);
        assert!(!rest.is_scrolling);

        props.active = true;
        state.request_focus();
        let focused = run_frame(&ctx, input_with_size([500.0, 140.0], Vec::new()), &mut state, &props);
        assert!(
            (focused.field_height - expected_cap).abs() < 0.5,
            "{theme:?}: very short panel must clamp focused height to {expected_cap}, got {}",
            focused.field_height
        );
        assert!(focused.field_height < FOCUSED_MIN_FIELD_HEIGHT);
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
        assert!((tiny.field_height - REST_FIELD_HEIGHT).abs() < 0.5);
        assert!(tiny.is_scrolling);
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
    let mut conv_rect_out = Rect::NOTHING;
    let mut comp_rect_out = Rect::NOTHING;
    let full = ctx
        .run_ui(input_with_size([744.0, 560.0], Vec::new()), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let body = ui.available_rect_before_wrap();
                props.panel_height = Some(body.height());
                let prev_h = composer.last_drop_rect().map_or(96.0, |r| {
                    r.height() + composer.predicted_field_height_delta(ui, true, body.height()) + 16.0
                });
                let split_y = (body.max.y - prev_h).max(body.min.y + 80.0);
                let conv_rect = Rect::from_min_max(body.min, egui::pos2(body.max.x, split_y));
                let comp_rect = Rect::from_min_max(egui::pos2(body.min.x, split_y), body.max);
                conv_rect_out = conv_rect;
                let _ = ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(conv_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                    |ui| view.show(ui, doc, ConversationViewOptions::default()),
                );
                let out = ui
                    .scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(comp_rect)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| show(ui, composer, &props),
                    )
                    .inner;
                comp_rect_out = out.drop_rect.unwrap_or(comp_rect);
            });
        })
        .discard_textures();
    (full, conv_rect_out, comp_rect_out)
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

        // Focus composer: grows on the same frame and keeps the last row visible and anchored to bottom.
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

                // After release, unfocused empty composer settles cleanly back to 1 line.
                let after = run_frame(&ctx, input_with_size([720.0, 600.0], Vec::new()), &mut state, &props);
                let expected_after = if start_focused {
                    FOCUSED_MIN_FIELD_HEIGHT
                } else {
                    REST_FIELD_HEIGHT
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
