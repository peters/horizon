//! Desktop-level idle-repaint regression tests for scroll anchoring, composer
//! focus growth, panel width resize, and `scroll_to_block`, using only the
//! shared settle helpers from PR 2484.

use std::fmt::Write as _;
use std::time::Duration;

use horizon_conversation::BlockId;
use horizon_core::PanelKind;

use crate::conversation_view::{BlockAlign, ScrollToBlock};

use super::add_capturing_panel;
use super::focus_height::{assert_idle_steps_quiet, quiet_conversation_app, run_idle_step, wait_for_panels_settled};

fn long_synthetic_transcript() -> String {
    let mut out = String::from("\x1b[?2004h");
    for turn in 1..=28 {
        let _ = write!(
            out,
            "\u{276f} Inspect harbour sensor {turn:02}.\r\n\r\n\
             \u{23fa} Station {turn:02} tide-pool telemetry is nominal across both transducers and all logs agree.\r\n\r\n"
        );
    }
    out.push_str(
        "\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\r\n\
         \u{276f} \r\n\
         \u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\r\n",
    );
    out
}

#[test]
fn scroll_anchor_transitions_settle_to_zero_idle_repaints() {
    let transcript = long_synthetic_transcript();
    let (_temp, ctx, mut app) = quiet_conversation_app();
    let (panel_id, _) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        transcript.as_bytes(),
        [40.0, 40.0],
        [760.0, 520.0],
    );
    wait_for_panels_settled(&ctx, &mut app, &[panel_id]);
    let mut clock = ctx.input(|i| i.time) + 1.0;

    // 1. Scroll up into mid-transcript and confirm zero idle repaints.
    let target_block = {
        let conv = app
            .panel_render_caches
            .conversation_views
            .get_mut(&panel_id)
            .expect("conversation view");
        conv.set_scroll_offset_y(240.0);
        let doc = app
            .board
            .panel(panel_id)
            .expect("panel")
            .conversation()
            .current()
            .expect("doc");
        doc.blocks[doc.blocks.len() / 2].id
    };
    let _ = run_idle_step(&ctx, &mut app, &mut clock, false);
    assert_idle_steps_quiet(
        &ctx,
        &mut app,
        &mut clock,
        false,
        30,
        Duration::from_millis(900),
        "scrolled up idle",
    );

    // 2. Narrow the panel (layout-context change) while scrolled up -> settles with zero idle repaints.
    if let Some(panel) = app.board.panel_mut(panel_id) {
        panel.layout.size[0] = 460.0;
    }
    let _ = run_idle_step(&ctx, &mut app, &mut clock, false);
    wait_for_panels_settled(&ctx, &mut app, &[panel_id]);
    assert_idle_steps_quiet(
        &ctx,
        &mut app,
        &mut clock,
        false,
        30,
        Duration::from_millis(900),
        "after width layout change",
    );

    // 3. Programmatic `scroll_to_block` -> settles cleanly with zero idle repaints.
    {
        let conv = app
            .panel_render_caches
            .conversation_views
            .get_mut(&panel_id)
            .expect("conversation view");
        assert_eq!(
            conv.scroll_to_block(target_block, BlockAlign::Center),
            ScrollToBlock::Scheduled
        );
        assert_eq!(
            conv.scroll_to_block(BlockId::new(u64::MAX), BlockAlign::Top),
            ScrollToBlock::NotLoaded
        );
    }
    let _ = run_idle_step(&ctx, &mut app, &mut clock, false);
    assert_idle_steps_quiet(
        &ctx,
        &mut app,
        &mut clock,
        false,
        30,
        Duration::from_millis(900),
        "after scroll_to_block",
    );

    // 4. Jump back to live tail -> settles cleanly with zero idle repaints.
    app.panel_render_caches
        .conversation_views
        .get_mut(&panel_id)
        .expect("conversation view")
        .jump_to_latest();
    let _ = run_idle_step(&ctx, &mut app, &mut clock, false);
    assert_idle_steps_quiet(
        &ctx,
        &mut app,
        &mut clock,
        false,
        30,
        Duration::from_millis(900),
        "after jump_to_latest",
    );
}
