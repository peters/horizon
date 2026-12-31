use horizon_core::{ConversationTextSize, PanelKind};

use super::{
    IDLE_CLAUDE_TRANSCRIPT, add_capturing_panel, app_with_flag, raw_input, run_app_frame_with_input,
    wait_for_conversation,
};
use crate::conversation_view::style::text_layout;

fn step_wide_frame(ctx: &egui::Context, app: &mut super::HorizonApp) {
    let input = raw_input([1600.0, 900.0], None);
    let _ = run_app_frame_with_input(ctx, app, input);
}

#[test]
fn composer_frame_aligns_with_text_column_at_476_700_and_1280_pt() {
    for target_view_width in [476.0_f32, 700.0, 1280.0] {
        let (_temp, ctx, mut app) = app_with_flag(true);
        // Panel outer width equals the view width because Conversation panels paint
        // body_rect edge-to-edge inside the panel inner frame; verify exact view width
        // from the rendered scroll_rect and adjust panel width if chrome takes inset px.
        let (panel_id, _writes) = add_capturing_panel(
            &mut app,
            PanelKind::Claude,
            IDLE_CLAUDE_TRANSCRIPT,
            [20.0, 20.0],
            [target_view_width, 520.0],
        );

        let _ = wait_for_conversation(&ctx, &mut app, panel_id, "composer column doc", |conv| {
            conv.current().is_some_and(|d| !d.blocks.is_empty())
        });
        step_wide_frame(&ctx, &mut app);

        let initial_scroll_w = app.panel_render_caches.conversation_views[&panel_id]
            .last_scroll_rect()
            .width();
        let inset = target_view_width - initial_scroll_w;
        if inset.abs() > 0.01 {
            if let Some(panel) = app.board.panel_mut(panel_id) {
                panel.layout.size = [target_view_width + inset, 520.0];
            }
            step_wide_frame(&ctx, &mut app);
            step_wide_frame(&ctx, &mut app);
        }

        let conv_view = &app.panel_render_caches.conversation_views[&panel_id];
        let scroll_rect = conv_view.last_scroll_rect();
        let col_rect = conv_view
            .last_layout()
            .column_rect
            .expect("rendered conversation column rect");
        let composer_rect = app.panel_render_caches.conversation_composers[&panel_id]
            .last_drop_rect()
            .expect("rendered composer frame rect");

        // Confirm Step 0.1 invariant: conv_rect width equals body_rect width and matches target_view_width.
        assert!(
            (scroll_rect.width() - target_view_width).abs() <= 0.5,
            "width={target_view_width}: expected scroll_rect width {target_view_width}, got {}",
            scroll_rect.width()
        );

        let expected_layout = text_layout(scroll_rect.width(), 1.0);
        assert!(
            (col_rect.width() - expected_layout.column_width).abs() <= 0.5,
            "width={target_view_width}: column_rect width {} != expected {}",
            col_rect.width(),
            expected_layout.column_width
        );

        // Contract: composer frame left and right edges match the text column at each panel width.
        assert!(
            (composer_rect.min.x - col_rect.min.x).abs() <= 0.5,
            "width={target_view_width}: composer left {} != column left {} (scroll_rect={scroll_rect:?})",
            composer_rect.min.x,
            col_rect.min.x
        );
        assert!(
            (composer_rect.max.x - col_rect.max.x).abs() <= 0.5,
            "width={target_view_width}: composer right {} != column right {} (scroll_rect={scroll_rect:?})",
            composer_rect.max.x,
            col_rect.max.x
        );
    }
}

#[test]
fn wide_view_at_1816_pt_aligns_composer_to_column_and_keeps_full_width_chrome() {
    let target_view_width = 1816.0_f32;
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (panel_id, _writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [20.0, 20.0],
        [target_view_width, 640.0],
    );

    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "wide 1816 doc", |conv| {
        conv.current().is_some_and(|d| !d.blocks.is_empty())
    });

    let step = |ctx: &egui::Context, app: &mut super::HorizonApp| {
        let input = raw_input([2000.0, 900.0], None);
        let _ = run_app_frame_with_input(ctx, app, input);
    };
    step(&ctx, &mut app);

    let initial_scroll_w = app.panel_render_caches.conversation_views[&panel_id]
        .last_scroll_rect()
        .width();
    let inset = target_view_width - initial_scroll_w;
    if inset.abs() > 0.01 {
        if let Some(panel) = app.board.panel_mut(panel_id) {
            panel.layout.size = [target_view_width + inset, 640.0];
        }
        step(&ctx, &mut app);
        step(&ctx, &mut app);
    }

    // Open the find bar so we verify it keeps the full view width in wide mode.
    app.panel_render_caches
        .conversation_finds
        .entry(panel_id)
        .or_default()
        .open_and_focus();
    step(&ctx, &mut app);

    let conv_view = &app.panel_render_caches.conversation_views[&panel_id];
    let scroll_rect = conv_view.last_scroll_rect();
    let col_rect = conv_view.last_layout().column_rect.expect("rendered wide column rect");
    let composer_rect = app.panel_render_caches.conversation_composers[&panel_id]
        .last_drop_rect()
        .expect("rendered wide composer rect");
    let expected_layout = text_layout(scroll_rect.width(), 1.0);
    let wide = crate::conversation_view::style::wide_layout(scroll_rect.width(), &expected_layout)
        .expect("1816 pt must be in wide mode");

    // Column and composer share the wide column x.
    assert!((col_rect.min.x - (scroll_rect.min.x + wide.column_left)).abs() <= 1.0);
    assert!((col_rect.width() - wide.column_width).abs() <= 1.0);
    assert!((composer_rect.min.x - col_rect.min.x).abs() <= 1.0);
    assert!((composer_rect.max.x - col_rect.max.x).abs() <= 1.0);

    // Scroll rect (vertical scrollbar) keeps the full view width.
    assert!((scroll_rect.width() - target_view_width).abs() <= 1.0);

    // Why strip (if present) keeps the full panel head band width (wider than or equal to scroll_rect and centered).
    if let Some(strip_rect) = conv_view.why_strip().last_strip_rect() {
        assert!(strip_rect.width() >= scroll_rect.width() - 1.0);
        assert!((strip_rect.center().x - scroll_rect.center().x).abs() <= 1.0);
    }

    // Find bar keeps the full panel head band width (wider than or equal to scroll_rect and centered).
    let bar_rect = app.panel_render_caches.conversation_finds[&panel_id]
        .bar_rect()
        .expect("rendered find bar rect");
    assert!(bar_rect.width() >= scroll_rect.width() - 1.0);
    assert!((bar_rect.center().x - scroll_rect.center().x).abs() <= 1.0);
}

#[test]
fn composer_edges_equal_column_edges_around_the_outline_start_and_at_wide_sizes() {
    // (text size percent, view width, wide expected): one width below and one at
    // or above the 72 em start of the outline space, at 100 % and at 150 %, and
    // the widths of a very wide display.
    for (percent, target_view_width, expect_wide) in [
        (100_u16, 1295.0_f32, false),
        (100, 1296.0, true),
        (100, 1450.0, true),
        (100, 3400.0, true),
        (100, 5000.0, true),
        (150, 1943.0, false),
        (150, 1944.0, true),
        (150, 2400.0, true),
    ] {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let (panel_id, _writes) = add_capturing_panel(
            &mut app,
            PanelKind::Claude,
            IDLE_CLAUDE_TRANSCRIPT,
            [20.0, 20.0],
            [target_view_width, 640.0],
        );
        let size = ConversationTextSize::from_percent(percent);
        let _ = app
            .board
            .panel_mut(panel_id)
            .expect("panel")
            .set_conversation_text_size(size);

        let _ = wait_for_conversation(&ctx, &mut app, panel_id, "composer step doc", |conv| {
            conv.current().is_some_and(|d| !d.blocks.is_empty())
        });
        let step = |ctx: &egui::Context, app: &mut super::HorizonApp| {
            let input = raw_input([target_view_width + 200.0, 900.0], None);
            let _ = run_app_frame_with_input(ctx, app, input);
        };
        step(&ctx, &mut app);

        let initial_scroll_w = app.panel_render_caches.conversation_views[&panel_id]
            .last_scroll_rect()
            .width();
        let inset = target_view_width - initial_scroll_w;
        if inset.abs() > 0.01 {
            if let Some(panel) = app.board.panel_mut(panel_id) {
                panel.layout.size = [target_view_width + inset, 640.0];
            }
            step(&ctx, &mut app);
            step(&ctx, &mut app);
        }

        let label = format!("{percent} % at {target_view_width} pt");
        let conv_view = &app.panel_render_caches.conversation_views[&panel_id];
        let scroll_rect = conv_view.last_scroll_rect();
        assert!(
            (scroll_rect.width() - target_view_width).abs() <= 0.01,
            "{label}: view width is {}",
            scroll_rect.width()
        );
        let col_rect = conv_view.last_layout().column_rect.expect("rendered column rect");
        let composer_rect = app.panel_render_caches.conversation_composers[&panel_id]
            .last_drop_rect()
            .expect("rendered composer rect");
        let layout = text_layout(scroll_rect.width(), size.factor());
        let wide = crate::conversation_view::style::wide_layout(scroll_rect.width(), &layout);
        assert_eq!(wide.is_some(), expect_wide, "{label}: wide mode");
        if let Some(wide) = wide {
            assert!(
                (col_rect.min.x - (scroll_rect.min.x + wide.column_left)).abs() <= 0.5,
                "{label}: column left {} is not the wide column left",
                col_rect.min.x
            );
        }
        assert!(
            (composer_rect.min.x - col_rect.min.x).abs() <= 0.5,
            "{label}: composer left {} != column left {}",
            composer_rect.min.x,
            col_rect.min.x
        );
        assert!(
            (composer_rect.max.x - col_rect.max.x).abs() <= 0.5,
            "{label}: composer right {} != column right {}",
            composer_rect.max.x,
            col_rect.max.x
        );
    }
}

#[test]
fn composer_and_column_start_on_the_same_whole_pixel_at_a_fractional_scale() {
    let scale = 1.25_f32;
    let (_temp, ctx, mut app) = app_with_flag(true);
    // The app keeps the zoom factor at 1.0, so the scale comes from the display.
    let scaled_input = || {
        let mut input = raw_input([2000.0, 900.0], None);
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(scale);
        input
    };
    let _ = run_app_frame_with_input(&ctx, &mut app, scaled_input());
    let (panel_id, _writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [20.0, 20.0],
        [1450.0, 640.0],
    );
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "composer pixel doc", |conv| {
        conv.current().is_some_and(|d| !d.blocks.is_empty())
    });
    for _ in 0..3 {
        let _ = run_app_frame_with_input(&ctx, &mut app, scaled_input());
    }
    assert!((ctx.pixels_per_point() - scale).abs() < f32::EPSILON);

    let conv_view = &app.panel_render_caches.conversation_views[&panel_id];
    let scroll_rect = conv_view.last_scroll_rect();
    let layout = text_layout(scroll_rect.width(), 1.0);
    assert!(
        crate::conversation_view::style::wide_layout(scroll_rect.width(), &layout).is_some(),
        "the view must be wide, width {}",
        scroll_rect.width()
    );
    let col_rect = conv_view.last_layout().column_rect.expect("rendered column rect");
    let composer_rect = app.panel_render_caches.conversation_composers[&panel_id]
        .last_drop_rect()
        .expect("rendered composer rect");
    let column_px = col_rect.min.x * scale;
    assert!(
        (column_px - column_px.round()).abs() < 0.05,
        "the column starts at {column_px} px, which is not a whole pixel"
    );
    assert!(
        (composer_rect.min.x - col_rect.min.x).abs() < 0.01,
        "composer left {} != column left {}",
        composer_rect.min.x,
        col_rect.min.x
    );
}

fn draft_with_pictures(
    app: &mut super::HorizonApp,
    ctx: &egui::Context,
    kind: PanelKind,
    transcript: &[u8],
    size: [f32; 2],
    percent: u16,
    pictures: usize,
) -> (super::PanelId, super::CapturedWrites) {
    use horizon_conversation::{AssetRef, ComposerAttachment};

    ctx.set_fonts(crate::app::bootstrap::configure_fonts());
    let (id, writes) = add_capturing_panel(app, kind, transcript, [40.0, 40.0], size);
    let _ = app
        .board
        .panel_mut(id)
        .expect("panel")
        .set_conversation_text_size(ConversationTextSize::from_percent(percent));
    let _ = super::wait_for_doc(ctx, app, id);
    let composer = app
        .panel_render_caches
        .conversation_composers
        .get_mut(&id)
        .expect("composer");
    if kind == super::REFUSES_WHILE_WORKING {
        composer.test_disable_working_queue = true;
    }
    composer.draft.set_text("one\ntwo\nthree\nfour").expect("draft");
    for index in 0..pictures {
        let name = format!("picture{index}.png");
        composer
            .draft
            .push_attachment(ComposerAttachment {
                asset: AssetRef::new(name.clone()),
                name,
                byte_size: 30,
                is_image: true,
                upload_percent: None,
            })
            .expect("picture");
    }
    composer.request_focus();
    for _ in 0..4 {
        let _ = super::frame(ctx, app, vec![]);
    }
    (id, writes)
}

#[test]
fn short_working_panel_keeps_the_controls_inside_on_the_refusal_frame_and_afterwards() {
    use super::{
        REFUSES_WHILE_WORKING, WORKING_GROK_TRANSCRIPT, find_text_rect, frame, key_press, key_release, take_writes,
    };
    use egui::{Key, Modifiers};

    for (width, height, zoom, percent, pictures) in [
        (320.0, 220.0, 1.0, 200, 1),
        (320.0, 220.0, 0.5, 200, 10),
        (320.0, 236.0, 0.75, 200, 10),
        (380.0, 236.0, 0.75, 175, 1),
        (700.0, 480.0, 1.0, 100, 1),
    ] {
        let (_temp, ctx, mut app) = app_with_flag(true);
        app.canvas_view.set_zoom(zoom);
        let (id, writes) = draft_with_pictures(
            &mut app,
            &ctx,
            REFUSES_WHILE_WORKING,
            WORKING_GROK_TRANSCRIPT,
            [width, height],
            percent,
            pictures,
        );
        let original = app.panel_render_caches.conversation_composers[&id].draft.clone();
        let dock = app.panel_render_caches.conversation_composers[&id]
            .last_drop_rect()
            .expect("composer");
        for tick in 0..6 {
            let events = match tick {
                1 => vec![key_press(Key::Enter, Modifiers::NONE)],
                2 => vec![key_release(Key::Enter, Modifiers::NONE)],
                _ => vec![],
            };
            let output = frame(&ctx, &mut app, events);
            let composer = &app.panel_render_caches.conversation_composers[&id];
            let body = app.terminal_body_screen_rects[&id].expand(0.5);
            let send = composer.last_send_button_screen_rect().expect("Send");
            let stop = composer.last_stop_button_screen_rect().expect("Stop");
            let count = composer.last_tray_count_screen_rect();
            for control in [send, stop].into_iter().chain(count) {
                assert!(
                    body.contains_rect(control),
                    "{width} {zoom} frame {tick}: {control:?} in {body:?}"
                );
            }
            if width <= 320.0 {
                assert!(count.is_some());
            } else if height >= 480.0 {
                assert!(count.is_none());
                assert_eq!(composer.last_attachment_tile_screen_rects().len(), pictures);
            }
            if let Some(count) = count {
                let model = composer.last_model_chip_screen_rect().expect("model chip");
                assert!(
                    model.right() <= count.left() && count.right() <= stop.left(),
                    "{width} {zoom} frame {tick}: {model:?}, {count:?}, {stop:?}, {send:?} in {body:?}"
                );
            }
            assert!(composer.last_field_screen_rect().expect("draft").bottom() < stop.top());
            assert!(stop.right() < send.left());
            let rect = composer.last_drop_rect().expect("composer");
            assert!(
                (rect.height() - dock.height()).abs() < 1.0,
                "{width} {zoom} frame {tick}: {dock:?} -> {rect:?}"
            );
            let hint = find_text_rect(&output, "Not queued · Support unknown");
            let notices = crate::app::test_support::drawn_texts(&output)
                .into_iter()
                .filter(|item| item.text.contains("Not queued"))
                .collect::<Vec<_>>();
            assert_eq!(notices.len(), 1);
            assert!(!notices[0].cut, "{width} {zoom}: {:?}", notices[0]);
            if tick == 0 {
                let hint = hint.expect("explain the unsent draft before the first attempt");
                let field = composer.last_field_screen_rect().expect("draft");
                assert!(body.contains_rect(hint), "{width} {zoom}: {hint:?} outside {body:?}");
                assert!(
                    field.bottom() <= hint.top() && hint.bottom() <= stop.top(),
                    "{width} {zoom}: {field:?} {hint:?} {stop:?}"
                );
            } else {
                assert!(hint.is_none(), "the refusal replaces the hint");
                assert!(find_text_rect(&output, "Not queued. Wait for Send.").is_some());
            }
            assert_eq!(composer.draft, original);
            assert_eq!(take_writes(&writes), [] as [Vec<u8>; 0]);
        }
        let composer = &app.panel_render_caches.conversation_composers[&id];
        if let Some(count) = composer.last_tray_count_screen_rect() {
            let _ = super::click_at(&ctx, &mut app, count.center());
            let composer = &app.panel_render_caches.conversation_composers[&id];
            assert!(composer.tray_popup_open());
            assert_eq!(composer.draft, original);
            assert_eq!(take_writes(&writes), [] as [Vec<u8>; 0]);
        }
    }
}

#[test]
fn short_idle_panel_keeps_the_model_picker_available_next_to_ten_attachments() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    app.sync.test_agent_catalogs = vec![super::model_picker::catalog_for(PanelKind::Claude)];
    let (id, writes) = draft_with_pictures(
        &mut app,
        &ctx,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [320.0, 220.0],
        200,
        10,
    );
    let composer = &app.panel_render_caches.conversation_composers[&id];
    let chip = composer.last_model_chip_screen_rect().expect("model chip");
    let count = composer.last_tray_count_screen_rect().expect("count");
    let send = composer.last_send_button_screen_rect().expect("send");
    assert!(chip.right() <= count.left() && count.right() <= send.left());
    let original = composer.draft.clone();
    let _ = super::click_at(&ctx, &mut app, chip.center());
    let composer = &app.panel_render_caches.conversation_composers[&id];
    assert!(composer.model_picker_open());
    assert_eq!(composer.draft, original);
    assert_eq!(super::take_writes(&writes), [] as [Vec<u8>; 0]);
}

#[test]
fn short_working_panel_keeps_the_closed_summary_legible_through_a_refusal() {
    use super::{REFUSES_WHILE_WORKING, WORKING_GROK_TRANSCRIPT, frame, key_press, key_release, take_writes};
    use egui::{Key, Modifiers, Shape};

    let quote = "Åge by pøyl.";
    let transcript = std::str::from_utf8(WORKING_GROK_TRANSCRIPT)
        .expect("UTF-8")
        .replace("Run the tide workspace tests.", quote);
    for (width, height, zoom, percent, pictures) in [
        (320.0, 260.0, 0.5, 200, 1),
        (320.0, 220.0, 1.0, 200, 1),
        (380.0, 236.0, 1.0, 175, 0),
        (320.0, 220.0, 1.5, 100, 1),
    ] {
        let (_temp, ctx, mut app) = app_with_flag(true);
        app.canvas_view.set_zoom(zoom);
        let (id, writes) = draft_with_pictures(
            &mut app,
            &ctx,
            REFUSES_WHILE_WORKING,
            transcript.as_bytes(),
            [width, height],
            percent,
            pictures,
        );
        let original = app.panel_render_caches.conversation_composers[&id].draft.clone();
        for tick in 0..6 {
            let events = match tick {
                1 => vec![key_press(Key::Enter, Modifiers::NONE)],
                2 => vec![key_release(Key::Enter, Modifiers::NONE)],
                _ => vec![],
            };
            let output = frame(&ctx, &mut app, events);
            let why = app.panel_render_caches.conversation_views[&id].why_strip();
            let strip = why.last_strip_screen_rect().expect("closed summary");
            let (ink, clip) = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text().contains(quote) => {
                        let ink = t.visual_bounding_rect();
                        strip.contains(ink.center()).then_some((ink, s.clip_rect))
                    }
                    _ => None,
                })
                .expect("quoted text in the summary");
            assert!(clip.contains_rect(ink), "{zoom} frame {tick}: {ink:?} in {clip:?}");
            let composer = &app.panel_render_caches.conversation_composers[&id];
            assert!(strip.bottom() <= composer.last_field_screen_rect().expect("draft").top());
            if tick > 0 {
                let refusal = composer.submit_error().expect("refusal");
                assert!(output.shapes.iter().any(|s| matches!(
                    &s.shape,
                    Shape::Text(t) if t.galley.text() == refusal && s.clip_rect.contains_rect(t.visual_bounding_rect())
                )));
            }
            assert!(composer.has_focus(&ctx));
            assert_eq!(composer.draft, original);
        }
        assert_eq!(take_writes(&writes), [] as [Vec<u8>; 0]);
    }
}

#[test]
fn picture_draft_stays_unsent_and_keeps_the_reading_position_across_a_held_press() {
    use super::{REFUSES_WHILE_WORKING, WORKING_GROK_TRANSCRIPT, find_text_rect, frame, take_writes};
    use egui::{Event, Modifiers, PointerButton};
    use std::fmt::Write as _;

    let mut transcript = String::new();
    for number in 1..=120 {
        write!(
            transcript,
            "❯ Ferry route {number:03}\r\n\r\n⏺ Departure at noon from pier {number:03}.\r\n\r\n"
        )
        .expect("write turn");
    }
    let mut replay = transcript.into_bytes();
    replay.extend_from_slice(IDLE_CLAUDE_TRANSCRIPT);
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (id, writes) = draft_with_pictures(&mut app, &ctx, REFUSES_WHILE_WORKING, &replay, [320.0, 520.0], 100, 2);
    app.panel_render_caches
        .conversation_composers
        .get_mut(&id)
        .expect("composer")
        .draft
        .set_text("")
        .expect("image-only draft");
    for _ in 0..4 {
        let _ = frame(&ctx, &mut app, vec![]);
    }

    let original = app.panel_render_caches.conversation_composers[&id].draft.clone();
    let view = app.panel_render_caches.conversation_views.get_mut(&id).expect("reader");
    let middle = view.scroll_offset_y() * 0.5;
    assert!(middle > 1000.0, "start with a full history");
    view.set_scroll_offset_y(middle);
    for _ in 0..4 {
        let _ = frame(&ctx, &mut app, vec![]);
    }
    let offset = app.panel_render_caches.conversation_views[&id].scroll_offset_y();
    for (working, update) in [(true, WORKING_GROK_TRANSCRIPT), (false, IDLE_CLAUDE_TRANSCRIPT)] {
        let pos = app.panel_render_caches.conversation_composers[&id]
            .last_send_button_screen_rect()
            .expect("Send")
            .center();
        let pointer = |pressed| {
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]
        };
        let _ = frame(&ctx, &mut app, pointer(true));
        let panel = app.board.panel(id).expect("panel");
        let before = panel.conversation().revision();
        panel.terminal().expect("receiver").feed_static_bytes(update);
        let _ = wait_for_conversation(&ctx, &mut app, id, "new agent state", |conv| conv.revision() > before);
        let _ = frame(&ctx, &mut app, pointer(false));
        for _ in 0..3 {
            let output = frame(&ctx, &mut app, vec![]);
            let composer = &app.panel_render_caches.conversation_composers[&id];
            assert_eq!(composer.last_stop_button_screen_rect().is_some(), working);
            assert_eq!(
                find_text_rect(&output, "Not queued · Support unknown").is_some(),
                working
            );
            assert_eq!(composer.draft, original);
            assert_eq!(take_writes(&writes), [] as [Vec<u8>; 0]);
            let reader = &app.panel_render_caches.conversation_views[&id];
            assert!(!reader.is_following_tail());
            assert!(
                (reader.scroll_offset_y() - offset).abs() < 1.0,
                "{offset} -> {}",
                reader.scroll_offset_y()
            );
        }
    }
}

mod draft_caret;
