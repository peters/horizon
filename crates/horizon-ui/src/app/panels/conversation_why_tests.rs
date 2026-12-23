use std::fmt::Write as _;
use std::time::Duration;

use egui::{Event, Key, Modifiers, PointerButton, Pos2, ViewportId};
use horizon_core::{Panel, PanelContent, PanelId, PanelKind, RuntimeState, StartupDecision, Terminal};

use super::super::{HorizonApp, PANEL_PADDING};
use super::conversation_jump_tests::painted_rows;
use crate::app::test_support::{
    enter_idle_rest, fixture_config, isolate_startup_background_workers, raw_input, run_app_frame_with_input,
    settle_startup_background_work, test_app_with_config_and_startup,
};
use crate::conversation_view::style::ConversationMetrics;
use crate::conversation_view::why_strip::WHY_STRIP_HEIGHT;
use crate::theme::ResolvedTheme;

mod sheet;

const VIEWPORT: [f32; 2] = [1280.0, 820.0];

fn long_claude_transcript() -> String {
    let mut out = String::from("\x1b[?2004h");
    for turn in 1..=28 {
        let prompt = if turn == 28 {
            "yes".to_owned()
        } else {
            format!("Inspect harbour sensor {turn:02} tide calibration.")
        };
        let reply = if turn == 27 {
            "Calibration offset verified. Should I publish the updated table?".to_owned()
        } else if turn == 28 {
            "Published the updated tide table. Should I run the smoke check?".to_owned()
        } else {
            format!("Station {turn:02} tide-pool telemetry is nominal across both transducers.")
        };
        let _ = write!(out, "\u{276f} {prompt}\r\n\r\n\u{23fa} {reply}\r\n\r\n");
    }
    out.push_str(
        "\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\r\n\
         \u{276f} \r\n\
         \u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\r\n",
    );
    out
}

fn no_person_claude_transcript() -> &'static [u8] {
    b"\x1b[?2004h\
      \xe2\x8f\xba Ready to help with the tide-pool project.\r\n\r\n\
      \xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\r\n\
      \xe2\x9d\xaf \r\n\
      \xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\r\n"
}

fn quiet_app(why_strip_enabled: bool) -> (tempfile::TempDir, egui::Context, HorizonApp) {
    let mut config = fixture_config();
    config.features.conversation_view = true;
    config.features.conversation_why_strip = why_strip_enabled;
    let (temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    isolate_startup_background_workers(&mut app);
    app.minimap_visible = false;
    (temp, ctx, app)
}

fn add_agent_panel(app: &mut HorizonApp, replay: &[u8]) -> PanelId {
    let ws = app
        .board
        .active_workspace
        .unwrap_or_else(|| app.board.create_workspace("tide-pool"));
    let terminal = Terminal::new_static(40, 120, 2000, false, replay, false);
    let next_id = app.board.panels.iter().map(|p| p.id.0).max().unwrap_or(0) + 1;
    let panel_id = PanelId(next_id);
    let mut panel = Panel::from_content(panel_id, ws, PanelKind::Claude, PanelContent::Terminal(terminal));
    panel.layout.position = [40.0, 40.0];
    panel.layout.size = [760.0, 560.0];
    app.board.panels.push(panel);
    app.board.workspace_mut(ws).expect("workspace").add_panel(panel_id);
    app.board.focus(panel_id);
    panel_id
}

fn step_frame(ctx: &egui::Context, app: &mut HorizonApp, clock: &mut f64, events: Vec<Event>) -> egui::FullOutput {
    *clock += 0.25;
    let mut input = raw_input(VIEWPORT, None);
    input.time = Some(*clock);
    input.events = events;
    run_app_frame_with_input(ctx, app, input)
}

fn click_pos(ctx: &egui::Context, app: &mut HorizonApp, clock: &mut f64, pos: Pos2) -> egui::FullOutput {
    let _ = step_frame(
        ctx,
        app,
        clock,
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
    step_frame(
        ctx,
        app,
        clock,
        vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
    )
}

#[test]
fn flag_off_matches_main_list_rect_and_no_person_message_takes_no_row() {
    let transcript = long_claude_transcript();
    let (_t1, ctx_off, mut app_off) = quiet_app(false);
    let id_off = add_agent_panel(&mut app_off, transcript.as_bytes());
    let mut clock_off = 1.0;
    settle_startup_background_work(&mut app_off, &[id_off], |app| {
        let _ = step_frame(&ctx_off, app, &mut clock_off, Vec::new());
    });
    let list_rect_off = app_off.panel_render_caches.conversation_views[&id_off].last_scroll_rect();
    assert_eq!(
        app_off.panel_render_caches.conversation_views[&id_off]
            .why_strip()
            .last_strip_rect(),
        None
    );

    // No person message with flag ON gives the exact same list rect and no row.
    let (_t2, ctx_empty, mut app_empty) = quiet_app(true);
    let id_empty = add_agent_panel(&mut app_empty, no_person_claude_transcript());
    let mut clock_empty = 1.0;
    settle_startup_background_work(&mut app_empty, &[id_empty], |app| {
        let _ = step_frame(&ctx_empty, app, &mut clock_empty, Vec::new());
    });
    let list_rect_empty = app_empty.panel_render_caches.conversation_views[&id_empty].last_scroll_rect();
    assert_eq!(
        app_empty.panel_render_caches.conversation_views[&id_empty]
            .why_strip()
            .last_strip_rect(),
        None
    );
    assert!(
        (list_rect_empty.min.y - list_rect_off.min.y).abs() <= 0.5
            && (list_rect_empty.height() - list_rect_off.height()).abs() <= 0.5,
        "no person message must keep exact list rect ({list_rect_empty:?} vs {list_rect_off:?})"
    );

    // With flag ON and person messages, strip sits flush under panel head
    // at exact WHY_STRIP_HEIGHT (34 pt) and list starts immediately below it.
    let (_t3, ctx_on, mut app_on) = quiet_app(true);
    let id_on = add_agent_panel(&mut app_on, transcript.as_bytes());
    let mut clock_on = 1.0;
    settle_startup_background_work(&mut app_on, &[id_on], |app| {
        let _ = step_frame(&ctx_on, app, &mut clock_on, Vec::new());
    });
    let view_on = &app_on.panel_render_caches.conversation_views[&id_on];
    let strip_rect = view_on.why_strip().last_strip_rect().expect("strip rect");
    let list_rect_on = view_on.last_scroll_rect();
    let expected_list_shift = WHY_STRIP_HEIGHT - PANEL_PADDING;
    assert!((strip_rect.height() - WHY_STRIP_HEIGHT).abs() <= 0.01);
    assert!(
        ((list_rect_off.min.y - strip_rect.min.y) - PANEL_PADDING).abs() <= 0.5,
        "strip must sit flush under panel head"
    );
    assert!(
        ((list_rect_on.min.y - list_rect_off.min.y) - expected_list_shift).abs() <= 0.5,
        "list top must start directly below strip"
    );
    assert!(
        ((list_rect_off.height() - list_rect_on.height()) - expected_list_shift).abs() <= 0.5,
        "list height must shrink cleanly for strip"
    );
}

#[test]
fn list_does_not_jump_when_strip_appears_under_anchor_rule() {
    let transcript = long_claude_transcript();
    let (_temp, ctx, mut app) = quiet_app(false);
    let panel_id = add_agent_panel(&mut app, transcript.as_bytes());
    let mut clock = 1.0;
    settle_startup_background_work(&mut app, &[panel_id], |app| {
        let _ = step_frame(&ctx, app, &mut clock, Vec::new());
    });

    // 1. Tail-follow stays pinned to bottom when strip appears.
    assert!(app.panel_render_caches.conversation_views[&panel_id].is_following_tail());
    app.template_config.features.conversation_why_strip = true;
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    assert!(
        app.panel_render_caches.conversation_views[&panel_id].is_following_tail(),
        "tail-following conversation must stay at bottom when strip appears"
    );

    // 2. Scrolled-up anchor does not jump when strip disappears and reappears.
    app.template_config.features.conversation_why_strip = false;
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    app.panel_render_caches
        .conversation_views
        .get_mut(&panel_id)
        .expect("view")
        .set_scroll_offset_y(240.0);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let painted = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let list_rect = |app: &HorizonApp| app.panel_render_caches.conversation_views[&panel_id].last_scroll_rect();
    let list_before = list_rect(&app);
    let rows_before = painted_rows(&painted, list_before);
    assert!(!app.panel_render_caches.conversation_views[&panel_id].is_following_tail());

    app.template_config.features.conversation_why_strip = true;
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let painted = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let list_after = list_rect(&app);
    let rows_after = painted_rows(&painted, list_after);
    assert!(
        list_after.min.y > list_before.min.y + 10.0,
        "the strip must move the list"
    );
    assert!(!app.panel_render_caches.conversation_views[&panel_id].is_following_tail());
    // The strip covers the top of the list. The rows below it keep their
    // screen pixel, so the offset moves with the top of the list.
    let mut compared = 0;
    for (text, before) in &rows_before {
        if let Some((_, after)) = rows_after.iter().find(|(row, _)| row == text) {
            assert!(
                (after - before).abs() <= 1.0,
                "row {text:?} jumped when the strip appeared: {before:.2} -> {after:.2}"
            );
            compared += 1;
        }
    }
    assert!(compared >= 3, "only {compared} rows are in both frames");
}

#[test]
fn idle_frames_have_zero_layout_and_zero_repaint_requests_closed_and_open() {
    let transcript = long_claude_transcript();
    let (_temp, ctx, mut app) = quiet_app(true);
    let panel_id = add_agent_panel(&mut app, transcript.as_bytes());
    let mut clock = 1.0;
    settle_startup_background_work(&mut app, &[panel_id], |app| {
        let _ = step_frame(&ctx, app, &mut clock, Vec::new());
    });

    // Release composer focus so egui's TextEdit caret blink does not schedule wakeups.
    app.panel_render_caches
        .conversation_composers
        .get_mut(&panel_id)
        .expect("composer")
        .release_focus(&ctx);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());

    let assert_quiet_30 = |ctx: &egui::Context, app: &mut HorizonApp, clock: &mut f64, label: &str| {
        // The frames before this point ran in real time, so the FPS meter still owes one refresh.
        enter_idle_rest(app);
        let strip_builds = app.panel_render_caches.conversation_views[&panel_id]
            .why_strip()
            .strip_layout_rebuilds();
        let sheet_builds = app.panel_render_caches.conversation_views[&panel_id]
            .why_strip()
            .sheet_layout_rebuilds();
        for step in 0..30 {
            let out = step_frame(ctx, app, clock, Vec::new());
            let delay = out
                .viewport_output
                .get(&ViewportId::ROOT)
                .map_or(Duration::MAX, |vp| vp.repaint_delay);
            assert!(
                delay >= Duration::from_millis(900),
                "{label} step {step}: unexpected repaint request (delay={delay:?})"
            );
        }
        let view = &app.panel_render_caches.conversation_views[&panel_id];
        assert_eq!(
            view.why_strip().strip_layout_rebuilds(),
            strip_builds,
            "{label}: idle frames rebuilt strip layout"
        );
        assert_eq!(
            view.why_strip().sheet_layout_rebuilds(),
            sheet_builds,
            "{label}: idle frames rebuilt sheet layout"
        );
    };

    assert_quiet_30(&ctx, &mut app, &mut clock, "closed why strip");

    // Open the why sheet and settle, then confirm zero layout and zero repaint requests.
    let strip_center = app.panel_render_caches.conversation_views[&panel_id]
        .why_strip()
        .last_strip_screen_rect()
        .expect("strip rect")
        .center();
    let _ = click_pos(&ctx, &mut app, &mut clock, strip_center);
    assert!(
        app.panel_render_caches.conversation_views[&panel_id]
            .why_strip()
            .is_open()
    );
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());

    assert_quiet_30(&ctx, &mut app, &mut clock, "open why sheet");
}

#[test]
fn composer_typing_works_with_sheet_open_and_escape_closes_sheet_first() {
    let transcript = long_claude_transcript();
    let (_temp, ctx, mut app) = quiet_app(true);
    let panel_id = add_agent_panel(&mut app, transcript.as_bytes());
    let mut clock = 1.0;
    settle_startup_background_work(&mut app, &[panel_id], |app| {
        let _ = step_frame(&ctx, app, &mut clock, Vec::new());
    });

    // Focus composer before opening the sheet, then click the strip:
    // composer must keep focus so typing enters the draft while the sheet stays open.
    app.panel_render_caches
        .conversation_composers
        .get_mut(&panel_id)
        .expect("composer")
        .request_focus();
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![Event::Text("draft ".to_owned())]);
    assert_eq!(
        app.panel_render_caches.conversation_composers[&panel_id].draft.text,
        "draft "
    );

    let strip_center = app.panel_render_caches.conversation_views[&panel_id]
        .why_strip()
        .last_strip_screen_rect()
        .expect("strip")
        .center();
    let _ = click_pos(&ctx, &mut app, &mut clock, strip_center);
    assert!(
        app.panel_render_caches.conversation_views[&panel_id]
            .why_strip()
            .is_open()
    );

    let _ = step_frame(&ctx, &mut app, &mut clock, vec![Event::Text("check tides".to_owned())]);
    assert!(
        app.panel_render_caches.conversation_views[&panel_id]
            .why_strip()
            .is_open(),
        "typing in focused composer must not close or toggle the sheet"
    );
    assert_eq!(
        app.panel_render_caches.conversation_composers[&panel_id].draft.text,
        "draft check tides"
    );

    // Escape closes the sheet first while keeping the draft intact.
    let _ = step_frame(
        &ctx,
        &mut app,
        &mut clock,
        vec![Event::Key {
            key: Key::Escape,
            physical_key: Some(Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    );
    assert!(
        !app.panel_render_caches.conversation_views[&panel_id]
            .why_strip()
            .is_open()
    );
    assert_eq!(
        app.panel_render_caches.conversation_composers[&panel_id].draft.text,
        "draft check tides"
    );
}

fn press_and_release(ctx: &egui::Context, app: &mut HorizonApp, clock: &mut f64, key: Key) {
    let _ = step_frame(
        ctx,
        app,
        clock,
        vec![Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    );
    let _ = step_frame(
        ctx,
        app,
        clock,
        vec![Event::Key {
            key,
            physical_key: Some(key),
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    );
}

fn measure_page_up_step(why_strip_enabled: bool) -> (f32, f32) {
    let transcript = long_claude_transcript();
    let (_temp, ctx, mut app) = quiet_app(why_strip_enabled);
    let panel_id = add_agent_panel(&mut app, transcript.as_bytes());
    let mut clock = 1.0;
    settle_startup_background_work(&mut app, &[panel_id], |app| {
        let _ = step_frame(&ctx, app, &mut clock, Vec::new());
    });
    app.panel_render_caches
        .conversation_composers
        .get_mut(&panel_id)
        .expect("composer")
        .release_focus(&ctx);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());

    assert_eq!(
        app.panel_render_caches.conversation_views[&panel_id]
            .why_strip()
            .last_strip_rect()
            .is_some(),
        why_strip_enabled
    );

    // Warm the bottom three viewports so slot heights in this range are exact
    // measured heights before measuring the page step.
    for _ in 0..3 {
        press_and_release(&ctx, &mut app, &mut clock, Key::PageUp);
    }
    press_and_release(&ctx, &mut app, &mut clock, Key::End);

    let view_width = app.panel_render_caches.conversation_views[&panel_id]
        .last_scroll_rect()
        .width();
    let line_h = ConversationMetrics::for_view(view_width, 1.0, ResolvedTheme::Dark).body_line_height;
    let bottom_y = app.panel_render_caches.conversation_views[&panel_id].scroll_offset_y();
    assert!(app.panel_render_caches.conversation_views[&panel_id].is_following_tail());

    press_and_release(&ctx, &mut app, &mut clock, Key::PageUp);
    let view = &app.panel_render_caches.conversation_views[&panel_id];
    let after_up1 = view.scroll_offset_y();
    let scroll_h = view.last_scroll_rect().height();
    let expected_step = (scroll_h - line_h).max(1.0);
    let first_step = bottom_y - after_up1;
    assert!(
        (first_step - expected_step).abs() <= 0.5,
        "why_strip_enabled={why_strip_enabled}: first PageUp step {first_step} != viewport ({scroll_h}) - line ({line_h}) = {expected_step}"
    );
    assert!(!view.is_following_tail());
    assert!(
        view.last_jump_to_live_rect().is_some(),
        "why_strip_enabled={why_strip_enabled}: Jump to live must appear on same frame"
    );

    press_and_release(&ctx, &mut app, &mut clock, Key::PageUp);
    let after_up2 = app.panel_render_caches.conversation_views[&panel_id].scroll_offset_y();
    assert!(
        ((after_up1 - after_up2) - expected_step).abs() <= 0.5,
        "why_strip_enabled={why_strip_enabled}: second PageUp step {} != {expected_step}",
        after_up1 - after_up2
    );

    press_and_release(&ctx, &mut app, &mut clock, Key::PageDown);
    let after_down1 = app.panel_render_caches.conversation_views[&panel_id].scroll_offset_y();
    assert!(
        ((after_down1 - after_up2) - expected_step).abs() <= 0.5,
        "why_strip_enabled={why_strip_enabled}: PageDown step {} != {expected_step}",
        after_down1 - after_up2
    );

    press_and_release(&ctx, &mut app, &mut clock, Key::PageDown);
    let view_end = &app.panel_render_caches.conversation_views[&panel_id];
    assert!(
        view_end.is_following_tail(),
        "why_strip_enabled={why_strip_enabled}: PageDown back to bottom must follow tail"
    );
    assert!(
        view_end.last_jump_to_live_rect().is_none(),
        "why_strip_enabled={why_strip_enabled}: Jump to live must hide at live bottom"
    );

    (scroll_h, first_step)
}

#[test]
fn page_up_step_matches_list_viewport_minus_one_line_with_strip_on_and_off() {
    let (scroll_h_on, step_on) = measure_page_up_step(true);
    let (scroll_h_off, step_off) = measure_page_up_step(false);
    let expected_shift = WHY_STRIP_HEIGHT - PANEL_PADDING;
    assert!(
        ((scroll_h_off - scroll_h_on) - expected_shift).abs() <= 0.5,
        "viewport height delta {} must equal strip shift {expected_shift} (off={scroll_h_off}, on={scroll_h_on})",
        scroll_h_off - scroll_h_on
    );
    assert!(
        ((step_off - step_on) - expected_shift).abs() <= 0.5,
        "PageUp step delta {} must equal strip shift {expected_shift} (off={step_off}, on={step_on})",
        step_off - step_on
    );
}

fn lane_claude_transcript() -> &'static [u8] {
    b"\x1b[?2004h\
      \xe2\x9d\xaf Inspect the tide-pool buoy parser offsets.\r\n\r\n\
      \xe2\x8f\xba I opened the parser module and drafted a five-step plan.\r\n\r\n\
      [lane buoy-parser] working | title: Tide offset fix | plan: read fixtures; edit decoder; run checks; verify export; write notes | 1 done | 2 working: editing parser | next: run harbour checks\r\n\r\n\
      \xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\r\n\
      \xe2\x9d\xaf \r\n\
      \xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\r\n"
}

#[test]
fn lane_idle_frames_have_zero_layout_rebuilds_and_zero_repaint_requests() {
    let (_temp, ctx, mut app) = quiet_app(true);
    let panel_id = add_agent_panel(&mut app, lane_claude_transcript());
    let mut clock = 1.0;
    settle_startup_background_work(&mut app, &[panel_id], |app| {
        let _ = step_frame(&ctx, app, &mut clock, Vec::new());
    });

    app.panel_render_caches
        .conversation_composers
        .get_mut(&panel_id)
        .expect("composer")
        .release_focus(&ctx);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());

    let why_closed = app.panel_render_caches.conversation_views[&panel_id].why_strip();
    assert_eq!(why_closed.last_lane_strip().tick_rects.len(), 5);
    assert_eq!(why_closed.last_lane_strip().count_text.as_deref(), Some("1 of 5"));
    assert_eq!(why_closed.last_lane_strip().word_text.as_deref(), Some("Working"));

    let assert_quiet_30 = |ctx: &egui::Context, app: &mut HorizonApp, clock: &mut f64, label: &str| {
        // The frames before this point ran in real time, so the FPS meter still owes one refresh.
        enter_idle_rest(app);
        let strip_builds = app.panel_render_caches.conversation_views[&panel_id]
            .why_strip()
            .strip_layout_rebuilds();
        let sheet_builds = app.panel_render_caches.conversation_views[&panel_id]
            .why_strip()
            .sheet_layout_rebuilds();
        for step in 0..30 {
            let out = step_frame(ctx, app, clock, Vec::new());
            let delay = out
                .viewport_output
                .get(&ViewportId::ROOT)
                .map_or(Duration::MAX, |vp| vp.repaint_delay);
            assert!(
                delay >= Duration::from_millis(900),
                "{label} step {step}: unexpected repaint request (delay={delay:?})"
            );
        }
        let view = &app.panel_render_caches.conversation_views[&panel_id];
        assert_eq!(view.why_strip().strip_layout_rebuilds(), strip_builds);
        assert_eq!(view.why_strip().sheet_layout_rebuilds(), sheet_builds);
    };

    assert_quiet_30(&ctx, &mut app, &mut clock, "closed lane strip");

    let strip_center = app.panel_render_caches.conversation_views[&panel_id]
        .why_strip()
        .last_strip_screen_rect()
        .expect("strip rect")
        .center();
    let _ = click_pos(&ctx, &mut app, &mut clock, strip_center);
    assert!(
        app.panel_render_caches.conversation_views[&panel_id]
            .why_strip()
            .is_open()
    );
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    assert_eq!(
        app.panel_render_caches.conversation_views[&panel_id]
            .why_strip()
            .last_plan_sheet()
            .step_rows
            .len(),
        5
    );

    assert_quiet_30(&ctx, &mut app, &mut clock, "open lane sheet");
}
