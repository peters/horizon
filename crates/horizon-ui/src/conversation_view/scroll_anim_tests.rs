//! Deterministic stepped-clock `ConversationView` integration tests for
//! [`super::ScrollAnimation`]: 190 ms ease-out, 1.5-viewport travel cap,
//! live moving bottom target while streaming, 1-frame cancellation across
//! every scrolling input (wheel, touchpad, thumb drag, track click, nav key),
//! F3 follow-tail release during animation, reduced motion, viewport-height
//! changes (CONV-51 / F7), and zero idle repaint requests.

use std::time::Duration;

use egui::{
    Context, Event, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, RawInput, Rect, TouchPhase, Vec2,
    ViewportId, pos2,
};
use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, ConversationDocumentBuilder, Node};

use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::ResolvedTheme;

use super::nav_keys::PageScrollDirection;
use super::scroll_anim::{SCROLL_ANIM_DURATION_SECS, SCROLL_ANIM_MAX_TRAVEL_VIEWPORTS};
use super::tests::{plain, test_ctx};
use super::{BlockAlign, ConversationView, ConversationViewOptions, ConversationViewOutput, ScrollToBlock};

const FRAME_DT: f64 = 1.0 / 60.0;

pub(super) struct SteppedFrame {
    pub(super) output: ConversationViewOutput,
    pub(super) repaint_delay: Duration,
}

pub(super) fn make_long_doc(block_count: u64, revision: u64) -> ConversationDocument {
    make_doc_of(1..=block_count, revision)
}

pub(super) fn make_doc_of(blocks: std::ops::RangeInclusive<u64>, revision: u64) -> ConversationDocument {
    let mut builder = ConversationDocumentBuilder::new(revision).has_conversation_form(true);
    for i in blocks {
        let body = if i % 2 == 1 {
            BlockBody::Person(vec![Node::Paragraph(vec![plain(&format!(
                "Inspect tide-pool station {i:03} calibration log."
            ))])])
        } else {
            BlockBody::Agent(vec![Node::Paragraph(vec![plain(&format!(
                "Station {i:03} pressure telemetry is nominal across both transducers.\n\
                 Secondary water depth reading {i:03} matches the harbour table."
            ))])])
        };
        builder
            .push_block(Block {
                id: BlockId::new(i * 2),
                body,
            })
            .expect("valid block");
    }
    builder.build()
}

pub(super) fn step_frame(
    ctx: &Context,
    clock: &mut f64,
    size: Vec2,
    events: Vec<Event>,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    options: ConversationViewOptions,
) -> SteppedFrame {
    let now = *clock;
    *clock += FRAME_DT;
    let mut output = ConversationViewOutput::default();
    let full = ctx
        .run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                time: Some(now),
                predicted_dt: 1.0 / 60.0,
                events,
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    output = view.show(ui, doc, options);
                });
            },
        )
        .discard_textures();
    let repaint_delay = full
        .viewport_output
        .get(&ViewportId::ROOT)
        .map_or(Duration::MAX, |vp| vp.repaint_delay);
    SteppedFrame { output, repaint_delay }
}

fn click_pos(
    ctx: &Context,
    clock: &mut f64,
    size: Vec2,
    pos: Pos2,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    options: ConversationViewOptions,
) -> SteppedFrame {
    let _ = step_frame(
        ctx,
        clock,
        size,
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
        view,
        doc,
        options,
    );
    step_frame(
        ctx,
        clock,
        size,
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
        view,
        doc,
        options,
    )
}

fn wheel_event(unit: MouseWheelUnit, delta: Vec2, source: MouseWheelSource, modifiers: Modifiers) -> Event {
    Event::MouseWheel {
        source,
        unit,
        delta,
        phase: TouchPhase::Move,
        modifiers,
    }
}

fn assert_settled_zero_repaints(
    ctx: &Context,
    clock: &mut f64,
    size: Vec2,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    options: ConversationViewOptions,
    label: &str,
) {
    assert!(!view.is_scroll_animating(), "{label}: animation must not stay active");
    assert!(
        !view.virtual_list.has_pending_scroll(),
        "{label}: virtual_list must not keep a pending scroll after settle"
    );
    // Step past egui's built-in line-wheel smoother and floating scrollbar fade-out (~0.25 s).
    for _ in 0..16 {
        let _ = step_frame(ctx, clock, size, Vec::new(), view, doc, options);
    }
    for _ in 0..2 {
        *clock += 0.5;
        let _ = step_frame(ctx, clock, size, Vec::new(), view, doc, options);
    }
    for i in 0..4 {
        let f = step_frame(ctx, clock, size, Vec::new(), view, doc, options);
        assert!(
            !view.is_scroll_animating(),
            "{label}: idle frame {i} re-armed animation"
        );
        assert!(
            !view.virtual_list.has_pending_scroll(),
            "{label}: idle frame {i} armed pending scroll"
        );
        assert_eq!(
            f.repaint_delay,
            Duration::MAX,
            "{label}: idle frame {i} requested repaint ({:?})",
            f.repaint_delay
        );
    }
}

#[test]
fn jump_to_live_caps_long_travel_animates_within_220ms_and_idles() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = 1.0_f64;
    let size = Vec2::new(760.0, 420.0);
    let doc = make_long_doc(260, 1);
    let options = ConversationViewOptions::default();
    let mut view = ConversationView::new(6001);

    for _ in 0..3 {
        let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
    }
    assert!(view.is_following_tail());
    let live_bottom = view.scroll_offset_y();
    let viewport_h = view.last_layout().scroll_rect.height();
    assert!(
        live_bottom > viewport_h * 15.0,
        "fixture must span > 15 viewports: bottom={live_bottom}, vh={viewport_h}"
    );

    // Move to the very top so Jump to live spans > 15 viewports.
    view.set_scroll_offset_y(0.0);
    let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
    assert!(!view.is_following_tail());
    let jump_rect = view
        .last_layout()
        .jump_to_live_rect
        .expect("Jump to live strip must appear");

    // Click Jump to live -> arms animation; first animated frame snaps within 1.5 viewports.
    let _ = click_pos(&ctx, &mut clock, size, jump_rect.center(), &mut view, &doc, options);
    assert!(view.is_scroll_animating(), "click must arm scroll animation");

    let start_clock = clock;
    let f0 = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
    assert!(view.is_scroll_animating());
    assert!(!f0.output.is_at_bottom, "follow mode turns on when animation lands");
    assert!(
        view.last_layout().jump_to_live_rect.is_none(),
        "Jump to live strip hides while animating to live"
    );
    assert_eq!(f0.repaint_delay, Duration::ZERO, "active animation must repaint");

    let metrics = crate::conversation_view::style::ConversationMetrics::for_view(
        view.last_layout().scroll_rect.width(),
        options.zoom,
        ResolvedTheme::Dark,
    );
    let content_pad_y = metrics.scroll_pad_top + metrics.scroll_pad_bottom;
    let start_y = view.scroll_offset_y();
    let max_travel = viewport_h * SCROLL_ANIM_MAX_TRAVEL_VIEWPORTS;
    let current_bottom = (view.virtual_list.total_height() + content_pad_y - viewport_h).max(0.0);
    let initial_remaining = current_bottom - start_y;
    assert!(
        start_y > live_bottom * 0.85,
        "frame 0 must snap past > 13 viewports of travel: start_y={start_y}, live_bottom={live_bottom}"
    );
    // Pre-measurement on frame 0 may refine estimated heights of newly-entered blocks
    // in the bottom 1.5-viewport window; verify the jump snapped to the arrival band.
    assert!(
        initial_remaining <= max_travel + 150.0 && initial_remaining >= max_travel * 0.5,
        "frame 0 must start in ~1.5-viewport ({max_travel}) arrival band, got remaining={initial_remaining}"
    );

    let mut prev_y = start_y;
    let mut landed_ms = None;
    let mut moving_frames = 0usize;
    for _ in 0..20 {
        let step_time = clock;
        let f = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
        let cur_y = view.scroll_offset_y();
        assert!(
            cur_y + 0.5 >= prev_y,
            "animation must advance monotonically: prev={prev_y}, cur={cur_y}"
        );
        if cur_y > prev_y + 1.0 {
            moving_frames += 1;
        }
        prev_y = cur_y;
        if !view.is_scroll_animating() {
            landed_ms = Some((step_time - start_clock) * 1_000.0);
            assert!(f.output.is_at_bottom, "follow_tail must be on at landing");
            assert!(view.is_following_tail());
            let expected_bottom =
                (f.output.total_height + content_pad_y - view.last_layout().scroll_rect.height()).max(0.0);
            assert!(
                (cur_y - expected_bottom).abs() <= 1.0,
                "must land at measured bottom {expected_bottom}, got {cur_y}"
            );
            break;
        }
        assert_eq!(f.repaint_delay, Duration::ZERO);
    }

    let elapsed_ms = landed_ms.expect("animation must land");
    assert!(
        elapsed_ms <= 220.0,
        "animation must finish within 220 ms, took {elapsed_ms:.1} ms"
    );
    assert!(
        moving_frames >= 6,
        "expected smooth multi-frame ease-out, saw only {moving_frames} moving frames"
    );
    assert_settled_zero_repaints(
        &ctx,
        &mut clock,
        size,
        &mut view,
        &doc,
        options,
        "after Jump to live lands",
    );
}

#[test]
fn live_bottom_target_tracks_streaming_growth_and_lands_with_follow_on() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = 1.0_f64;
    let size = Vec2::new(760.0, 420.0);
    let mut block_count = 140_u64;
    let mut revision = 1_u64;
    let mut doc = make_long_doc(block_count, revision);
    let options = ConversationViewOptions::default();
    let mut view = ConversationView::new(6002);

    for _ in 0..3 {
        let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
    }
    let initial_bottom = view.scroll_offset_y();
    view.set_scroll_offset_y(0.0);
    let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);

    // Start animation to live bottom while streaming adds 2 blocks every frame.
    view.animate_to_latest();
    let start_clock = clock;
    let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
    assert!(view.is_scroll_animating());

    let mut prev_y = view.scroll_offset_y();
    let mut landed_ms = None;
    for _ in 0..20 {
        block_count += 2;
        revision += 1;
        doc = make_long_doc(block_count, revision);
        let step_time = clock;
        let f = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
        let cur_y = view.scroll_offset_y();
        assert!(
            cur_y + 0.5 >= prev_y,
            "streaming animation must advance monotonically: prev={prev_y}, cur={cur_y}"
        );
        prev_y = cur_y;
        if !view.is_scroll_animating() {
            landed_ms = Some((step_time - start_clock) * 1_000.0);
            assert!(f.output.is_at_bottom, "must enable follow_tail on landing");
            assert!(
                cur_y > initial_bottom + 200.0,
                "must land on newly streamed bottom ({cur_y} > {initial_bottom})"
            );
            break;
        }
    }
    assert!(landed_ms.expect("streaming animation must land") <= 220.0);

    // Further streaming after landing keeps following the tail automatically.
    let landed_y = view.scroll_offset_y();
    block_count += 2;
    revision += 1;
    doc = make_long_doc(block_count, revision);
    let post = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
    assert!(post.output.is_at_bottom);
    assert!(view.scroll_offset_y() > landed_y);
    assert_settled_zero_repaints(
        &ctx,
        &mut clock,
        size,
        &mut view,
        &doc,
        options,
        "after streaming live landing",
    );
}

fn setup_animating_to_bottom(
    salt: u64,
    size: Vec2,
    doc: &ConversationDocument,
    options: ConversationViewOptions,
) -> (Context, f64, ConversationView) {
    let ctx = test_ctx();
    let mut clock = 1.0_f64;
    let mut view = ConversationView::new(salt);
    for _ in 0..3 {
        let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, doc, options);
    }
    view.set_scroll_offset_y(0.0);
    let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, doc, options);
    view.animate_to_latest();
    for _ in 0..3 {
        let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, doc, options);
    }
    assert!(view.is_scroll_animating());
    (ctx, clock, view)
}

#[test]
fn upward_wheel_and_touchpad_cancel_within_one_frame_and_preserve_f3_release() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let size = Vec2::new(760.0, 420.0);
    let doc = make_long_doc(180, 1);
    let options = ConversationViewOptions::default();

    for (idx, (label, unit, delta_y, source)) in [
        ("wheel", MouseWheelUnit::Line, 2.0_f32, MouseWheelSource::Unknown),
        ("touchpad", MouseWheelUnit::Point, 6.0_f32, MouseWheelSource::Trackpad),
    ]
    .into_iter()
    .enumerate()
    {
        let (ctx, mut clock, mut view) = setup_animating_to_bottom(6010 + idx as u64, size, &doc, options);
        let center = view.last_layout().scroll_rect.center();
        let before = view.scroll_offset_y();
        let _ = step_frame(
            &ctx,
            &mut clock,
            size,
            vec![
                Event::PointerMoved(center),
                wheel_event(unit, Vec2::new(0.0, delta_y), source, Modifiers::NONE),
            ],
            &mut view,
            &doc,
            options,
        );
        assert!(!view.is_scroll_animating(), "{label} must cancel in 1 frame");
        assert!(!view.is_following_tail(), "F3: {label} must keep follow_tail off");
        assert!(view.scroll_offset_y() < before);
        assert_settled_zero_repaints(
            &ctx,
            &mut clock,
            size,
            &mut view,
            &doc,
            options,
            &format!("after {label} cancel"),
        );
    }
}

#[test]
fn downward_wheel_cancels_loaded_top_animation_within_one_frame() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let size = Vec2::new(760.0, 420.0);
    let doc = make_long_doc(180, 1);
    let options = ConversationViewOptions::default();
    let ctx = test_ctx();
    let mut clock = 1.0_f64;
    let mut view = ConversationView::new(6012);
    for _ in 0..3 {
        let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
    }
    assert_eq!(view.animate_to_history_top(), ScrollToBlock::Scheduled);
    for _ in 0..3 {
        let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
    }
    assert!(view.is_scroll_animating());
    let center = view.last_layout().scroll_rect.center();
    let _ = step_frame(
        &ctx,
        &mut clock,
        size,
        vec![
            Event::PointerMoved(center),
            wheel_event(
                MouseWheelUnit::Point,
                Vec2::new(0.0, -40.0),
                MouseWheelSource::Trackpad,
                Modifiers::NONE,
            ),
        ],
        &mut view,
        &doc,
        options,
    );
    assert!(
        !view.is_scroll_animating(),
        "downward wheel must cancel HistoryTop animation in 1 frame"
    );
    assert_settled_zero_repaints(
        &ctx,
        &mut clock,
        size,
        &mut view,
        &doc,
        options,
        "after downward wheel cancel",
    );
}

#[test]
fn scrollbar_track_click_cancels_within_one_frame() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let size = Vec2::new(760.0, 420.0);
    let doc = make_long_doc(180, 1);
    let options = ConversationViewOptions::default();
    let (ctx, mut clock, mut view) = setup_animating_to_bottom(6013, size, &doc, options);
    let scroll_rect = view.last_layout().scroll_rect;
    let track_top = pos2(scroll_rect.max.x - 5.0, scroll_rect.min.y + 30.0);
    let before = view.scroll_offset_y();
    let _ = step_frame(
        &ctx,
        &mut clock,
        size,
        vec![
            Event::PointerMoved(track_top),
            Event::PointerButton {
                pos: track_top,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
        &mut view,
        &doc,
        options,
    );
    assert!(
        !view.is_scroll_animating(),
        "scrollbar track press must cancel animation within 1 frame"
    );
    assert!(
        view.scroll_offset_y() < before - 500.0,
        "track click near top must jump scroll upward: before={before}, after={}",
        view.scroll_offset_y()
    );
    let _ = step_frame(
        &ctx,
        &mut clock,
        size,
        vec![Event::PointerButton {
            pos: track_top,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        &mut view,
        &doc,
        options,
    );
    // The view measured new heights, so it paints one more frame at the released offset.
    let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
    assert_settled_zero_repaints(&ctx, &mut clock, size, &mut view, &doc, options, "after track click");
}

#[test]
fn scrollbar_thumb_drag_cancels_within_one_frame() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let size = Vec2::new(760.0, 420.0);
    let doc = make_long_doc(180, 1);
    let options = ConversationViewOptions::default();
    let (ctx, mut clock, mut view) = setup_animating_to_bottom(6014, size, &doc, options);
    let scroll_rect = view.last_layout().scroll_rect;
    let thumb_pos = pos2(scroll_rect.max.x - 5.0, scroll_rect.max.y - 16.0);
    let drag_pos = pos2(scroll_rect.max.x - 5.0, scroll_rect.center().y);
    let _ = step_frame(
        &ctx,
        &mut clock,
        size,
        vec![
            Event::PointerMoved(thumb_pos),
            Event::PointerButton {
                pos: thumb_pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
        &mut view,
        &doc,
        options,
    );
    assert!(
        !view.is_scroll_animating(),
        "pressing scrollbar thumb must cancel animation within 1 frame"
    );
    let _ = step_frame(
        &ctx,
        &mut clock,
        size,
        vec![Event::PointerMoved(drag_pos)],
        &mut view,
        &doc,
        options,
    );
    assert!(!view.is_scroll_animating());
    let _ = step_frame(
        &ctx,
        &mut clock,
        size,
        vec![Event::PointerButton {
            pos: drag_pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        &mut view,
        &doc,
        options,
    );
    // The view measured new heights, so it paints one more frame at the released offset.
    let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
    assert_settled_zero_repaints(&ctx, &mut clock, size, &mut view, &doc, options, "after thumb drag");
}

#[test]
fn nav_key_cancels_within_one_frame_and_non_scrolling_wheel_keeps_animation() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let size = Vec2::new(760.0, 420.0);
    let doc = make_long_doc(180, 1);
    let options = ConversationViewOptions::default();

    // 1. Navigation key (`scroll_page` / PageUp) cancels within 1 frame.
    {
        let (ctx, mut clock, mut view) = setup_animating_to_bottom(6015, size, &doc, options);
        let full_rect = view.last_layout().full_rect;
        let before = view.scroll_offset_y();
        assert!(view.scroll_page(PageScrollDirection::Up, full_rect, &doc, options));
        assert!(
            !view.is_scroll_animating(),
            "PageUp must cancel active animation immediately"
        );
        let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
        assert!(view.scroll_offset_y() < before - 100.0);
        assert_settled_zero_repaints(&ctx, &mut clock, size, &mut view, &doc, options, "after PageUp cancel");
    }

    // 2. Non-scrolling inputs (Shift+wheel, Ctrl+wheel, sideways swipe) do NOT cancel animation.
    for (idx, ev) in [
        wheel_event(
            MouseWheelUnit::Line,
            Vec2::new(0.0, 1.0),
            MouseWheelSource::Unknown,
            Modifiers::SHIFT,
        ),
        wheel_event(
            MouseWheelUnit::Line,
            Vec2::new(0.0, 1.0),
            MouseWheelSource::Unknown,
            Modifiers::CTRL,
        ),
        wheel_event(
            MouseWheelUnit::Point,
            Vec2::new(-30.0, 4.0),
            MouseWheelSource::Trackpad,
            Modifiers::NONE,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let (ctx, mut clock, mut view) = setup_animating_to_bottom(6016 + idx as u64, size, &doc, options);
        let center = view.last_layout().scroll_rect.center();
        let _ = step_frame(
            &ctx,
            &mut clock,
            size,
            vec![Event::PointerMoved(center), ev],
            &mut view,
            &doc,
            options,
        );
        assert!(
            view.is_scroll_animating(),
            "non-vertical/modifier wheel case {idx} must not cancel active scroll animation"
        );
    }
}

#[test]
fn reduced_motion_jumps_immediately_for_bottom_loaded_top_and_block() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    ctx.all_styles_mut(|style| style.animation_time = 0.0);
    let mut clock = 1.0_f64;
    let size = Vec2::new(760.0, 420.0);
    let doc = make_long_doc(200, 1);
    let options = ConversationViewOptions::default();
    let mut view = ConversationView::new(6020);

    for _ in 0..3 {
        let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
    }

    // Home under reduced motion lands at 0.0 on the very first frame.
    assert_eq!(view.animate_to_history_top(), ScrollToBlock::Scheduled);
    let f_top = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
    assert!(!view.is_scroll_animating());
    assert!(!f_top.output.is_at_bottom);
    assert!(view.scroll_offset_y() <= 0.5);

    // Jump to live / End under reduced motion lands at the exact live bottom on the very first frame.
    let metrics = super::style::ConversationMetrics::for_view(
        view.last_layout().scroll_rect.width(),
        options.zoom,
        ResolvedTheme::Dark,
    );
    let content_pad_y = metrics.scroll_pad_top + metrics.scroll_pad_bottom;
    view.animate_to_latest();
    let f_bot = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
    assert!(!view.is_scroll_animating());
    assert!(f_bot.output.is_at_bottom);
    let expected_bottom =
        (f_bot.output.total_height + content_pad_y - view.last_layout().scroll_rect.height()).max(0.0);
    assert!(expected_bottom > 0.0);
    assert_eq!(
        view.scroll_offset_y(),
        expected_bottom,
        "reduced-motion End must land on the live bottom of the landing frame"
    );
    let settled_bottom = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
    assert!(settled_bottom.output.is_at_bottom);
    let expected_settled_bottom =
        (settled_bottom.output.total_height + content_pad_y - view.last_layout().scroll_rect.height()).max(0.0);
    assert_eq!(
        view.scroll_offset_y(),
        expected_settled_bottom,
        "reduced-motion End must stay on the live bottom of the settled frame"
    );

    // Animated scroll_to_block hook under reduced motion lands immediately; absent block returns NotLoaded.
    let mid_id = doc.blocks[doc.blocks.len() / 2].id;
    assert_eq!(
        view.animate_scroll_to_block(BlockId::new(u64::MAX), BlockAlign::Top),
        ScrollToBlock::NotLoaded
    );
    assert!(view.is_following_tail(), "NotLoaded refusal must not mutate state");
    assert_eq!(
        view.animate_scroll_to_block(mid_id, BlockAlign::Center),
        ScrollToBlock::Scheduled
    );
    let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
    assert!(!view.is_scroll_animating());
    assert!(!view.is_following_tail());
    assert_settled_zero_repaints(
        &ctx,
        &mut clock,
        size,
        &mut view,
        &doc,
        options,
        "after reduced-motion jumps",
    );
}

#[test]
fn home_animation_and_viewport_resize_during_animation_converge_cleanly() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = 1.0_f64;
    let size = Vec2::new(760.0, 420.0);
    let doc = make_long_doc(200, 1);
    let options = ConversationViewOptions::default();
    let mut view = ConversationView::new(6030);

    for _ in 0..3 {
        let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
    }

    // Animate Home from bottom -> snaps to <= 1.5 viewports, lands at 0.0 within 220 ms.
    assert_eq!(view.animate_to_history_top(), ScrollToBlock::Scheduled);
    let start_clock = clock;
    let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
    assert!(view.is_scroll_animating());
    let mut prev_y = view.scroll_offset_y();
    let mut landed_ms = None;
    for _ in 0..20 {
        let step_time = clock;
        let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
        let cur_y = view.scroll_offset_y();
        assert!(cur_y <= prev_y + 0.5, "Home must move monotonically upward");
        prev_y = cur_y;
        if !view.is_scroll_animating() {
            landed_ms = Some((step_time - start_clock) * 1_000.0);
            assert!(cur_y <= 0.5, "Home must land at 0.0, got {cur_y}");
            assert!(!view.is_following_tail());
            break;
        }
    }
    assert!(landed_ms.expect("Home animation must land") <= 220.0);

    // Animate back to bottom while viewport shrinks mid-animation (composer focus growth / F7).
    view.animate_to_latest();
    let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
    assert!(view.is_scroll_animating());
    let shorter = Vec2::new(760.0, 340.0);
    for _ in 0..20 {
        let _ = step_frame(&ctx, &mut clock, shorter, Vec::new(), &mut view, &doc, options);
        if !view.is_scroll_animating() {
            break;
        }
    }
    assert!(!view.is_scroll_animating());
    assert!(view.is_following_tail());
    let _ = SCROLL_ANIM_DURATION_SECS;
    assert_settled_zero_repaints(
        &ctx,
        &mut clock,
        shorter,
        &mut view,
        &doc,
        options,
        "after viewport shrink during animation",
    );
}

#[test]
fn stale_wheel_coast_does_not_self_cancel_but_fresh_wheel_cancels_in_one_frame() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = 1.0_f64;
    let size = Vec2::new(760.0, 420.0);
    let doc = make_long_doc(200, 1);
    let options = ConversationViewOptions::default();
    let mut view = ConversationView::new(6040);

    for _ in 0..3 {
        let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
    }
    let center = view.last_layout().scroll_rect.center();

    // Send a strong Line wheel burst so egui's WheelState still has active coasting.
    let _ = step_frame(
        &ctx,
        &mut clock,
        size,
        vec![
            Event::PointerMoved(center),
            wheel_event(
                MouseWheelUnit::Line,
                Vec2::new(0.0, 6.0),
                MouseWheelSource::Unknown,
                Modifiers::NONE,
            ),
        ],
        &mut view,
        &doc,
        options,
    );
    assert!(!view.is_following_tail());

    // Immediately trigger End while WheelState is still coasting: must NOT self-cancel.
    view.animate_to_latest();
    let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
    assert!(view.is_scroll_animating(), "launch frame must start animation");
    let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
    assert!(
        view.is_scroll_animating(),
        "stale pre-jump wheel coasting must not self-cancel animation"
    );

    // A genuine fresh upward wheel event cancels within one frame even while coasting.
    let _ = step_frame(
        &ctx,
        &mut clock,
        size,
        vec![
            Event::PointerMoved(center),
            wheel_event(
                MouseWheelUnit::Line,
                Vec2::new(0.0, 2.0),
                MouseWheelSource::Unknown,
                Modifiers::NONE,
            ),
        ],
        &mut view,
        &doc,
        options,
    );
    assert!(
        !view.is_scroll_animating(),
        "fresh wheel event must cancel animation within one frame"
    );
    assert!(!view.is_following_tail());
    assert_settled_zero_repaints(
        &ctx,
        &mut clock,
        size,
        &mut view,
        &doc,
        options,
        "after fresh wheel cancel",
    );
}

/// Whether the view follows the end, and its offset, after End during a flick with this coast.
fn end_during_a_flick(coast: Option<MouseWheelSource>) -> (bool, f32) {
    let ctx = test_ctx();
    let mut clock = 1.0_f64;
    let size = Vec2::new(760.0, 420.0);
    let doc = make_long_doc(260, 1);
    let options = ConversationViewOptions::default();
    let mut view = ConversationView::new(6101);
    for _ in 0..3 {
        let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
    }
    view.set_scroll_offset_y(view.scroll_offset_y() * 0.5);
    let center = view.last_layout().scroll_rect.center();
    let _ = step_frame(
        &ctx,
        &mut clock,
        size,
        vec![Event::PointerMoved(center)],
        &mut view,
        &doc,
        options,
    );
    for step in 0..35_u8 {
        if step == 5 {
            view.animate_to_latest();
        }
        let source = if step < 5 {
            Some(MouseWheelSource::Trackpad)
        } else {
            coast
        };
        let events = source
            .map(|source| wheel_event(MouseWheelUnit::Point, Vec2::new(0.0, 20.0), source, Modifiers::NONE))
            .into_iter()
            .collect();
        let _ = step_frame(&ctx, &mut clock, size, events, &mut view, &doc, options);
    }
    for _ in 0..30 {
        let _ = step_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, options);
    }
    (view.is_following_tail(), view.scroll_offset_y())
}

#[test]
fn momentum_of_a_flick_does_not_cancel_end() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let quiet = end_during_a_flick(None);
    assert!(quiet.0, "control: End without a coast reaches the end, {quiet:?}");
    let coast = end_during_a_flick(Some(MouseWheelSource::Momentum));
    assert!(
        coast.0 && (coast.1 - quiet.1).abs() < 1.0,
        "(follows the end, offset) after End in a macOS momentum coast: {coast:?}, without a coast: {quiet:?}"
    );
}
