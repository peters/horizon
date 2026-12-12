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
fn composer_edges_equal_column_edges_on_both_sides_of_the_wide_step() {
    // (text size percent, view width, wide expected): one width below and one at
    // or above the 60.5 em step, at 100 % and at 150 %.
    for (percent, target_view_width, expect_wide) in [
        (100_u16, 1088.0_f32, false),
        (100, 1089.0, true),
        (100, 1450.0, true),
        (150, 1633.0, false),
        (150, 1634.0, true),
        (150, 1816.0, true),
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
