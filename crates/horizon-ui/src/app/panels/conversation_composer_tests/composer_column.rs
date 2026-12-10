use horizon_core::PanelKind;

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
