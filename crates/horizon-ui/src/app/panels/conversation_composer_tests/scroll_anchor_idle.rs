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

fn visible_text(output: &egui::FullOutput, label: &str) -> egui::Rect {
    output
        .shapes
        .iter()
        .find_map(|s| {
            let mut rows = Vec::new();
            super::collect_shape_texts(&s.shape, &mut rows);
            rows.into_iter()
                .find(|(text, rect)| text.contains(label) && s.clip_rect.contains_rect(*rect))
                .map(|(_, rect)| rect)
        })
        .unwrap_or_else(|| panic!("missing or clipped {label}"))
}

fn open_group_after_wheel(wheel: f32, trailing: &str) {
    use super::{click_at, frame, take_writes};
    use egui::{Event, Modifiers, MouseWheelSource, MouseWheelUnit, TouchPhase, vec2};

    let mut transcript = long_synthetic_transcript();
    transcript.push_str("❯ Show stations\r\n\r\n");
    for i in 1..=24 {
        let _ = write!(transcript, "● Bash(station-{i:02})\r\n  ⎿ outcome-{i:02}\r\n");
    }
    let _ = write!(transcript, "● Done.\r\n\r\n{trailing}");
    let (_temp, ctx, mut app) = quiet_conversation_app();
    ctx.set_fonts(crate::app::bootstrap::configure_fonts());
    app.sidebar_visible = false;
    let (id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        transcript.as_bytes(),
        [40.0; 2],
        [520.0, 480.0],
    );
    wait_for_panels_settled(&ctx, &mut app, &[id]);
    let draft = "one\ntwo\nthree\nfour";
    let editor = app.panel_render_caches.conversation_composers.get_mut(&id).unwrap();
    editor.draft.set_text(draft).unwrap();
    editor.request_focus();
    let mut output = frame(&ctx, &mut app, vec![]);
    for _ in 0..4 {
        output = frame(&ctx, &mut app, vec![]);
    }
    let label = "24 tool calls";
    if wheel > 0.0 {
        let pos = visible_text(&output, label).center();
        let _ = frame(
            &ctx,
            &mut app,
            vec![
                Event::PointerMoved(pos),
                Event::MouseWheel {
                    source: MouseWheelSource::Unknown,
                    unit: MouseWheelUnit::Point,
                    delta: vec2(0.0, wheel),
                    modifiers: Modifiers::NONE,
                    phase: TouchPhase::Move,
                },
            ],
        );
        for _ in 0..30 {
            output = frame(&ctx, &mut app, vec![]);
        }
    }
    assert_eq!(
        app.panel_render_caches.conversation_views[&id].is_following_tail(),
        wheel == 0.0
    );
    let before = visible_text(&output, label);
    let _ = click_at(&ctx, &mut app, before.center());
    let first = frame(&ctx, &mut app, vec![Event::PointerGone]);
    let opened = visible_text(&first, label);
    visible_text(&first, "station-01");
    visible_text(&first, "outcome-01");
    if trailing.is_empty() {
        assert!(opened.top() < before.top());
    } else {
        assert!((opened.top() - before.top()).abs() <= 0.5);
    }
    let mut clock = ctx.input(|i| i.time) + 1.0;
    for _ in 0..4 {
        let _ = run_idle_step(&ctx, &mut app, &mut clock, false);
    }
    assert_idle_steps_quiet(
        &ctx,
        &mut app,
        &mut clock,
        false,
        8,
        Duration::from_millis(900),
        "open group",
    );
    let settled = frame(&ctx, &mut app, vec![]);
    assert!((visible_text(&settled, label).top() - opened.top()).abs() <= 0.5);
    assert_eq!(app.panel_render_caches.conversation_composers[&id].draft.text, draft);
    assert_eq!(take_writes(&writes), Vec::<Vec<u8>>::new());
}

#[test]
fn opening_a_group_over_a_draft_keeps_the_first_result_above_jump_to_live() {
    open_group_after_wheel(0.0, "");
}

#[test]
fn opening_a_group_after_scrolling_reveals_its_first_command_and_result() {
    open_group_after_wheel(9.25, "");
}

#[test]
fn opening_a_group_with_space_below_keeps_it_in_place() {
    open_group_after_wheel(0.0, "● Next.\r\n\r\n● Last.\r\n\r\n");
}
