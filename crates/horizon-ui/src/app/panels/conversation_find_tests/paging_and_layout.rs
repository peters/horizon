//! Paging, hold, scrollbar marks, why strip, scroll-away, animation cancel, and
//! long-code-line horizontal reveal tests for Conversation find.

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers, MouseWheelUnit, TouchPhase, Vec2, ViewportId};
use horizon_conversation::BlockId;
use horizon_core::{
    BlockHits, CanvasViewState, ConversationPtyWidthMode, FindCounts, Panel, PanelContent, PanelId, PanelKind,
    RuntimeState, StartupDecision, Terminal,
};

use super::{key_press, linux_ctrl, settle_find_worker, setup_find_app, step_frame};
use crate::app::HorizonApp;
use crate::app::bootstrap::configure_fonts;
use crate::app::test_support::{
    fixture_config, isolate_startup_background_workers, settle_startup_background_work,
    test_app_with_config_and_startup,
};
use crate::conversation_view::find::{FindScope, ScrollbarFindMarks, compute_scrollbar_mark_fractions};
use crate::conversation_view::find_bar::FindBarIds;

fn setup_paged_find_app(turns: usize) -> (tempfile::TempDir, egui::Context, HorizonApp, PanelId, f64) {
    let mut cfg = fixture_config();
    cfg.features.conversation_view = true;
    cfg.features.conversation_pty_width = ConversationPtyWidthMode::Fixed;
    let (temp, ctx, mut app) = test_app_with_config_and_startup(
        &cfg,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    ctx.set_fonts(configure_fonts());
    isolate_startup_background_workers(&mut app);
    app.canvas_view = CanvasViewState::default();

    let ws = app.board.create_workspace("tide-pool");
    let mut payload = String::new();
    let _ = write!(
        payload,
        "\x1b[38;2;228;233;244m\u{276f} turn 0000: inspect oldhash_only calibration.\r\n\r\n\
         \u{23fa} Basin 0000 summary: oldhash_only reading nominal.\r\n\r\n"
    );
    for turn in 1..turns {
        let _ = write!(
            payload,
            "\x1b[38;2;228;233;244m\u{276f} turn {turn:04}: inspect tide-pool gauge.\r\n\r\n\
             \u{23fa} Basin {turn:04} summary: coastal sensor readings nominal.\r\n\
               Channel A-{turn:04}: 1.42 m steady.\r\n\
               Channel B-{turn:04}: salinity 34.1 psu.\r\n\
               Channel C-{turn:04}: pressure 1014 hPa.\r\n\r\n"
        );
    }
    let _ = write!(
        payload,
        "\x1b[38;2;228;233;244m\u{276f} turn final: check bottom_marker now.\r\n\r\n\
         \u{23fa} Final summary: bottom_marker and oldhash_only check.\r\n\r\n"
    );
    let terminal = Terminal::new_static(36, 100, 6_000, false, payload.as_bytes(), false);
    let panel_id = PanelId(1);
    let mut panel = Panel::from_content(panel_id, ws, PanelKind::Claude, PanelContent::Terminal(terminal));
    panel.layout.position = [40.0, 40.0];
    panel.layout.size = [936.0, 620.0];
    app.board.panels.push(panel);
    app.board.workspace_mut(ws).expect("workspace").add_panel(panel_id);
    app.board.focus(panel_id);

    let mut clock = 1.0;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
        if app
            .board
            .panel(panel_id)
            .is_some_and(|p| p.conversation().current().is_some())
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    (temp, ctx, app, panel_id, clock)
}

fn load_all_older_pages(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId, clock: &mut f64) {
    if let Some(view) = app.panel_render_caches.conversation_views.get_mut(&panel_id) {
        let _ = view.scroll_to_loaded_top();
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(view) = app.panel_render_caches.conversation_views.get_mut(&panel_id) {
            let _ = view.scroll_to_loaded_top();
        }
        let _ = step_frame(ctx, app, clock, Vec::new());
        if !app
            .board
            .panel(panel_id)
            .expect("panel")
            .conversation()
            .has_more_history_above()
        {
            break;
        }
        if let Some(panel) = app.board.panel_mut(panel_id) {
            let _ = panel.request_older_conversation_page(&app.conversation_worker);
        }
        assert!(app.conversation_worker.wait_until_idle(Duration::from_secs(2)));
        assert!(Instant::now() < deadline, "timed out loading older pages");
    }
    let _ = step_frame(ctx, app, clock, Vec::new());
}

#[test]
fn paging_older_history_search_hold_release_and_write_nothing_invariant() {
    let (_temp, ctx, mut app, panel_id, mut clock) = setup_paged_find_app(420);

    // At live bottom with unloaded older history: "Older messages are not searched" shows.
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    assert!(
        app.board
            .panel(panel_id)
            .expect("panel")
            .conversation()
            .has_more_history_above()
    );
    assert!(
        app.panel_render_caches.conversation_finds[&panel_id].older_history_drawn(),
        "bar must draw 'Older messages are not searched' when has_more_history_above is true"
    );

    load_all_older_pages(&ctx, &mut app, panel_id, &mut clock);
    assert!(
        !app.panel_render_caches.conversation_finds[&panel_id].older_history_drawn(),
        "when full history is loaded with no gaps, 'Older messages are not searched' must hide"
    );

    // B1 condition (a): find writes nothing to HistoryViewKey, loaded_page_ranges, or current() Arc.
    let (key_before, ranges_before, tail_arc_before) = {
        let src = app.board.panel(panel_id).expect("panel").conversation();
        (
            src.history_view_key(),
            src.loaded_page_ranges().to_vec(),
            src.current().expect("tail"),
        )
    };

    app.panel_render_caches
        .conversation_finds
        .get_mut(&panel_id)
        .expect("find")
        .set_query_for_test("oldhash_only");
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    settle_find_worker(&ctx, &mut app, &mut clock);

    let counts = app.panel_render_caches.conversation_finds[&panel_id]
        .counts()
        .expect("counts")
        .clone();
    assert!(
        FindScope::All.total_count(&counts) >= 3,
        "find must count render_doc (older page + tail)"
    );

    let (key_after, ranges_after, tail_arc_after) = {
        let src = app.board.panel(panel_id).expect("panel").conversation();
        (
            src.history_view_key(),
            src.loaded_page_ranges().to_vec(),
            src.current().expect("tail"),
        )
    };
    assert_eq!(key_before, key_after, "B1(a): find must not change HistoryViewKey");
    assert_eq!(
        ranges_before, ranges_after,
        "B1(a): find must not change loaded_page_ranges"
    );
    assert!(
        Arc::ptr_eq(&tail_arc_before, &tail_arc_after),
        "B1(a): find must not mutate current() Arc"
    );

    // B5 hold + B5(b) 60 idle frames + B5(c) release on query clear.
    verify_paging_hold_and_release(&ctx, &mut app, panel_id, &mut clock);
}

fn verify_paging_hold_and_release(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId, clock: &mut f64) {
    for _ in 0..4 {
        let _ = step_frame(ctx, app, clock, Vec::new());
    }
    if let Some(view) = app.panel_render_caches.conversation_views.get_mut(&panel_id) {
        view.jump_to_latest();
    }
    let _ = step_frame(ctx, app, clock, Vec::new());
    let _ = step_frame(ctx, app, clock, Vec::new());
    assert!(app.panel_render_caches.conversation_views[&panel_id].is_following_tail());
    assert!(
        app.board
            .panel(panel_id)
            .expect("panel")
            .conversation()
            .has_older_history_loaded()
    );

    if let Some(focused) = ctx.memory(egui::Memory::focused) {
        ctx.memory_mut(|m| m.surrender_focus(focused));
    }
    settle_startup_background_work(app, &[panel_id], |app| {
        let _ = step_frame(ctx, app, clock, Vec::new());
    });
    for _ in 0..4 {
        *clock += 0.5;
        let _ = step_frame(ctx, app, clock, Vec::new());
    }
    let repaints = (0..60)
        .filter(|_| {
            step_frame(ctx, app, clock, Vec::new()).viewport_output[&ViewportId::ROOT]
                .repaint_delay
                .is_zero()
        })
        .count();
    assert_eq!(
        repaints, 0,
        "B5(b): 60 idle frames with hold on must request 0 immediate repaints"
    );

    app.panel_render_caches
        .conversation_finds
        .get_mut(&panel_id)
        .expect("find")
        .set_query_for_test("");
    let _ = step_frame(ctx, app, clock, Vec::new());
    assert!(app.conversation_worker.wait_until_idle(Duration::from_secs(2)));
    let _ = step_frame(ctx, app, clock, Vec::new());
    assert!(
        !app.board
            .panel(panel_id)
            .expect("panel")
            .conversation()
            .has_older_history_loaded()
    );
}

#[test]
fn scrollbar_mark_with_top_reserve_1000_uses_loaded_origin_over_content_height() {
    let counts = FindCounts {
        revision: 1,
        blocks: vec![
            BlockHits {
                block_id: BlockId::new(10),
                by_role: [1, 0, 0, 0],
            },
            BlockHits {
                block_id: BlockId::new(20),
                by_role: [0, 2, 0, 0],
            },
        ],
        by_role: [1, 2, 0, 0],
    };
    let marks = ScrollbarFindMarks {
        counts: &counts,
        scope: FindScope::All,
        current_block: Some(BlockId::new(20)),
    };
    // top_reserve = 1000.0, scroll_pad_top = 12.0 -> loaded_origin_y = 1012.0; content_height = 2000.0
    let fractions = compute_scrollbar_mark_fractions(marks, 1012.0, 2000.0, |id| match id.line() {
        10 => Some(100.0),
        20 => Some(488.0),
        _ => None,
    });
    assert_eq!(fractions.len(), 2);
    assert!((fractions[0].0 - (1012.0 + 100.0) / 2000.0).abs() < 1e-4);
    assert!(!fractions[0].1);
    assert!((fractions[1].0 - (1012.0 + 488.0) / 2000.0).abs() < 1e-4);
    assert!(fractions[1].1);
}

#[test]
fn why_strip_stays_put_and_sheet_takes_escape_before_bar_and_ctrl_f_closes_sheet() {
    let replay = b"\xe2\x9d\xaf Summarize tide-pool status.\r\n\r\n\xe2\x8f\xba All checks pass with hash.\r\n";
    let (_temp, ctx, mut app, panel_id, _writes, mut clock) = setup_find_app(replay, [936.0, 620.0]);
    let strip_before = app.panel_render_caches.conversation_views[&panel_id]
        .why_strip()
        .last_strip_rect();

    // Open bar -> why strip keeps its exact rect, bar is below it.
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let strip_open = app.panel_render_caches.conversation_views[&panel_id]
        .why_strip()
        .last_strip_rect();
    assert_eq!(strip_before, strip_open, "opening find bar must not move the why strip");
    if let (Some(strip), Some(bar)) = (
        strip_open,
        app.panel_render_caches.conversation_finds[&panel_id].bar_rect(),
    ) {
        assert!(
            bar.min.y >= strip.max.y - 0.5,
            "find bar must dock under the why strip: strip={strip:?}, bar={bar:?}"
        );
    }

    // Open why strip sheet with bar open -> first Escape closes sheet only.
    if let Some(strip) = strip_open {
        let click_pos = strip.center();
        let _ = step_frame(
            &ctx,
            &mut app,
            &mut clock,
            vec![
                Event::PointerMoved(click_pos),
                Event::PointerButton {
                    pos: click_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
                Event::PointerButton {
                    pos: click_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
        if app.panel_render_caches.conversation_views[&panel_id]
            .why_strip()
            .is_open()
        {
            let _ = step_frame(
                &ctx,
                &mut app,
                &mut clock,
                vec![key_press(Key::Escape, Modifiers::NONE)],
            );
            let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
            assert!(
                !app.panel_render_caches.conversation_views[&panel_id]
                    .why_strip()
                    .is_open(),
                "first Escape must close why strip sheet"
            );
            assert!(
                app.panel_render_caches.conversation_finds[&panel_id].is_open(),
                "find bar must remain open after Escape closes why strip sheet"
            );

            // Re-open sheet, press Ctrl+F -> closes sheet and focuses find field.
            let _ = step_frame(
                &ctx,
                &mut app,
                &mut clock,
                vec![
                    Event::PointerMoved(click_pos),
                    Event::PointerButton {
                        pos: click_pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Modifiers::NONE,
                    },
                    Event::PointerButton {
                        pos: click_pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
            let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
            let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
            let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
            assert!(
                !app.panel_render_caches.conversation_views[&panel_id]
                    .why_strip()
                    .is_open(),
                "Ctrl+F must close open why strip sheet"
            );
            assert!(app.panel_render_caches.conversation_finds[&panel_id].field_has_focus(&ctx, panel_id));
        }
    }
}

#[test]
fn scroll_away_after_jump_stays_put_and_end_animation_is_cancelled_by_enter() {
    let mut replay = String::new();
    for i in 1..=28 {
        let _ = write!(
            replay,
            "\u{276f} Turn {i}: inspect tide-pool sensor {i}.\r\n\r\n\
             \u{23fa} Result {i}: calibration hash_{i:02} and common hash verified across multiple lines of output.\r\n\r\n"
        );
    }
    let (_temp, ctx, mut app, panel_id, _writes, mut clock) = setup_find_app(replay.as_bytes(), [936.0, 520.0]);

    // Open bar, search "hash_05", let jump settle.
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![Event::Text("hash_05".to_owned())]);
    settle_find_worker(&ctx, &mut app, &mut clock);
    for _ in 0..5 {
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    }

    // Wheel scroll 400 pt -> view moves and stays there for 10 frames.
    let hover = app.panel_screen_rects[&panel_id].center();
    let offset_before_wheel = app.panel_render_caches.conversation_views[&panel_id].scroll_offset_y();
    let _ = step_frame(
        &ctx,
        &mut app,
        &mut clock,
        vec![
            Event::PointerMoved(hover),
            Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: Vec2::new(0.0, 400.0),
                phase: TouchPhase::Move,
                modifiers: Modifiers::NONE,
                source: egui::MouseWheelSource::Unknown,
            },
        ],
    );
    // Let egui's wheel coast finish, then verify the view stays put for 10 frames.
    for _ in 0..20 {
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    }
    let offset_after_wheel = app.panel_render_caches.conversation_views[&panel_id].scroll_offset_y();
    assert!(
        (offset_after_wheel - offset_before_wheel).abs() > 250.0,
        "wheel must move conversation view: before={offset_before_wheel}, after={offset_after_wheel}"
    );
    for _ in 0..10 {
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    }
    let offset_10_later = app.panel_render_caches.conversation_views[&panel_id].scroll_offset_y();
    assert!(
        (offset_10_later - offset_after_wheel).abs() < 1.0,
        "find must not pull view back after user scrolls away: after_wheel={offset_after_wheel}, 10_frames_later={offset_10_later}"
    );

    // Start scroll animation to bottom (like End), then press Enter in find field -> instant jump, no animation.
    app.panel_render_caches
        .conversation_views
        .get_mut(&panel_id)
        .expect("view")
        .animate_to_latest();
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    assert!(
        app.panel_render_caches.conversation_views[&panel_id].is_scroll_animating(),
        "animate_to_latest should be animating"
    );
    let field_id = FindBarIds::for_panel(panel_id.0).field;
    ctx.memory_mut(|m| m.request_focus(field_id));
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    assert!(
        !app.panel_render_caches.conversation_views[&panel_id].is_scroll_animating(),
        "Enter in find field must cancel running scroll animation"
    );
    assert!(
        !app.panel_render_caches.conversation_views[&panel_id].is_following_tail(),
        "Enter in find field must release tail follow"
    );
}

#[test]
fn long_code_line_column_300_reveals_horizontally_in_476_pt_panel_without_moving_list() {
    let prefix = "x".repeat(300);
    let mut replay = String::new();
    for i in 1..=8 {
        let _ = write!(
            replay,
            "\u{276f} Turn {i}: inspect tide-pool.\r\n\r\n\u{23fa} Summary {i} steady.\r\n\r\n"
        );
    }
    let _ = write!(
        replay,
        "\u{23fa} Wide code sample:\r\n```rust\r\nlet line = \"{prefix}hash_col300_target_end\";\r\n```\r\n\r\n"
    );
    for i in 9..=16 {
        let _ = write!(
            replay,
            "\u{276f} Turn {i}: inspect tide-pool.\r\n\r\n\u{23fa} Summary {i} steady.\r\n\r\n"
        );
    }

    let (_temp, ctx, mut app, panel_id, _writes, mut clock) = setup_find_app(replay.as_bytes(), [476.0, 520.0]);
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![Event::Text("hash_col300".to_owned())]);
    settle_find_worker(&ctx, &mut app, &mut clock);

    // Press Enter and run 3 reveal frames.
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let offset_after_pin = app.panel_render_caches.conversation_views[&panel_id].scroll_offset_y();
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let offset_after_horiz = app.panel_render_caches.conversation_views[&panel_id].scroll_offset_y();

    assert!(
        (offset_after_horiz - offset_after_pin).abs() < 2.0,
        "horizontal code scroll must not move vertical list: pin={offset_after_pin}, after={offset_after_horiz}"
    );
}

fn assert_find_bar_geometry_at_width(replay: &[u8], panel_w: f32) {
    use egui::{Rect, pos2, vec2};

    use crate::app::PANEL_PADDING;
    use crate::app::panel_chrome::PanelHead;
    use crate::conversation_view::find_bar::{FIND_BAR_HEIGHT_NARROW, FIND_BAR_HEIGHT_WIDE};

    let (_temp, ctx, mut app, panel_id, _writes, mut clock) = setup_find_app(replay, [panel_w, 620.0]);
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);

    // Expected values derived strictly from the panel rect and PanelHead constants.
    let panel = app.board.panel(panel_id).expect("panel");
    let panel_rect = Rect::from_min_size(
        pos2(panel.layout.position[0], panel.layout.position[1]),
        vec2(panel.layout.size[0], panel.layout.size[1]),
    );
    let head = PanelHead::for_rect(panel_rect, true);
    let panel_min_x = panel_rect.min.x;
    let panel_max_x = panel_rect.max.x;
    let head_bottom = head.head_rect.max.y;
    let body_min_x = panel_min_x + PANEL_PADDING;
    let body_max_x = panel_max_x - PANEL_PADDING;
    let expected_h = if (body_max_x - body_min_x) < 520.0 {
        FIND_BAR_HEIGHT_NARROW
    } else {
        FIND_BAR_HEIGHT_WIDE
    };
    let row2 = head.row2.expect("row2");
    let expected_tab_left = row2.min.x + head.pad_x;
    let expected_details_right = row2.max.x - head.pad_x;

    for with_strip in [true, false] {
        app.template_config.features.conversation_why_strip = with_strip;
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());

        let find_state = &app.panel_render_caches.conversation_finds[&panel_id];
        let bar_rect = find_state.bar_rect().expect("bar rect");
        let well_rect = find_state.well_rect().expect("well rect");
        let close_rect = find_state.close_rect().expect("close rect");
        let list_rect = find_state.list_rect().expect("list rect");

        let expected_top = if with_strip {
            let strip_rect = app.panel_render_caches.conversation_views[&panel_id]
                .why_strip()
                .last_strip_rect()
                .expect("why strip rect");
            assert!(
                (bar_rect.min.x - strip_rect.min.x).abs() <= 0.01 && (bar_rect.max.x - strip_rect.max.x).abs() <= 0.01,
                "width={panel_w}: bar x ({}..{}) must equal why strip x ({}..{})",
                bar_rect.min.x,
                bar_rect.max.x,
                strip_rect.min.x,
                strip_rect.max.x
            );
            strip_rect.max.y
        } else {
            head_bottom
        };

        assert!(
            (bar_rect.min.x - (panel_min_x + 1.0)).abs() <= 0.01
                && (bar_rect.max.x - (panel_max_x - 1.0)).abs() <= 0.01,
            "width={panel_w} (strip={with_strip}): bar x must span panel inner edges"
        );
        assert!(
            (bar_rect.min.y - expected_top).abs() <= 0.01,
            "width={panel_w} (strip={with_strip}): bar top ({}) must be flush at {expected_top}",
            bar_rect.min.y
        );
        assert!(
            (bar_rect.height() - expected_h).abs() <= 0.01,
            "width={panel_w} (strip={with_strip}): bar height ({}) must be {expected_h}",
            bar_rect.height()
        );
        assert!(
            (list_rect.min.y - bar_rect.max.y).abs() <= 0.01
                && (list_rect.min.x - body_min_x).abs() <= 0.01
                && (list_rect.max.x - body_max_x).abs() <= 0.01,
            "width={panel_w} (strip={with_strip}): transcript rect must start at bar bottom and keep its x"
        );
        assert!(
            (well_rect.min.x - expected_tab_left).abs() <= 0.01,
            "width={panel_w} (strip={with_strip}): well left ({}) must equal head tab left ({expected_tab_left})",
            well_rect.min.x
        );
        assert!(
            (close_rect.max.x - expected_details_right).abs() <= 0.01,
            "width={panel_w} (strip={with_strip}): Close right ({}) must equal Details right ({expected_details_right})",
            close_rect.max.x
        );
    }
}

#[test]
fn find_bar_edge_to_edge_geometry_and_head_alignment_at_380_476_936() {
    use crate::conversation_view::find_bar::FIND_BAR_HEIGHT_NARROW;

    let replay = super::multi_block_transcript();
    for panel_w in [380.0_f32, 476.0, 936.0] {
        assert_find_bar_geometry_at_width(&replay, panel_w);
    }

    // View-width threshold check: panel_w = 531 -> view_width = 515 (< 520) while band_width = 529 (>= 520).
    // The 520 pt threshold stays the width of the view, so the bar uses the 84 pt two-row form.
    let (_temp, ctx, mut app, panel_id, _writes, mut clock) = setup_find_app(&replay, [531.0, 620.0]);
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let bar_thresh = app.panel_render_caches.conversation_finds[&panel_id]
        .bar_rect()
        .expect("bar rect at view_width 515");
    assert!(
        (bar_thresh.height() - FIND_BAR_HEIGHT_NARROW).abs() <= 0.01,
        "view width 515 (< 520) must use two-row bar even when band width is 529, got {}",
        bar_thresh.height()
    );

    assert_older_history_notice_full_short_none_across_widths();
}

fn measure_chips_and_older_notices(ctx: &egui::Context, counts: &FindCounts) -> (f32, f32, f32) {
    use egui::{Color32, FontId};

    ctx.fonts_mut(|fonts| {
        let mut total_chips_w = 0.0_f32;
        for (idx, &scope) in FindScope::ALL.iter().enumerate() {
            let label_w = fonts
                .layout_no_wrap(scope.label().to_owned(), FontId::proportional(12.5), Color32::WHITE)
                .size()
                .x;
            let count_w = fonts
                .layout_no_wrap(
                    scope.total_count(counts).to_string(),
                    FontId::proportional(10.5),
                    Color32::WHITE,
                )
                .size()
                .x;
            let single_w = (20.0 + label_w + 6.0 + count_w).ceil();
            if idx > 0 {
                total_chips_w += 6.0;
            }
            total_chips_w += single_w;
        }
        let full_w = fonts
            .layout_no_wrap(
                "Older messages are not searched".to_owned(),
                FontId::proportional(11.5),
                Color32::WHITE,
            )
            .size()
            .x;
        let short_w = fonts
            .layout_no_wrap(
                "Older not searched".to_owned(),
                FontId::proportional(11.5),
                Color32::WHITE,
            )
            .size()
            .x;
        (total_chips_w, full_w, short_w)
    })
}

fn assert_older_history_notice_full_short_none_across_widths() {
    use egui::{Rect, pos2, vec2};

    use crate::app::panel_chrome::PanelHead;
    use crate::conversation_view::find_bar::OlderHistoryNotice;

    let (_temp, ctx, mut app, panel_id, mut clock) = setup_paged_find_app(420);
    let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
    app.panel_render_caches
        .conversation_finds
        .get_mut(&panel_id)
        .expect("find")
        .set_query_for_test("g");
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    settle_find_worker(&ctx, &mut app, &mut clock);

    let counts = app.panel_render_caches.conversation_finds[&panel_id]
        .counts()
        .expect("counts")
        .clone();
    assert!(
        FindScope::All.total_count(&counts) >= 100
            && FindScope::Person.total_count(&counts) >= 100
            && FindScope::Agent.total_count(&counts) >= 100,
        "fixture must produce three-digit scope counts, got {:?}",
        counts.by_role
    );

    // Measure chip row and full/short notice widths independently from fonts and constants
    // (never calling choose_older_history_notice).
    let (chips_row_w, full_notice_w, short_notice_w) = measure_chips_and_older_notices(&ctx, &counts);

    for (panel_w, expected) in [
        (936.0_f32, OlderHistoryNotice::Full),
        (540.0_f32, OlderHistoryNotice::Short),
        (476.0_f32, OlderHistoryNotice::None),
        (380.0_f32, OlderHistoryNotice::None),
    ] {
        app.board.panel_mut(panel_id).expect("panel").layout.size = [panel_w, 620.0];
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());

        let panel = app.board.panel(panel_id).expect("panel");
        let panel_rect = Rect::from_min_size(
            pos2(panel.layout.position[0], panel.layout.position[1]),
            vec2(panel.layout.size[0], panel.layout.size[1]),
        );
        let head = PanelHead::for_rect(panel_rect, true);
        if panel_w < crate::conversation_view::find_bar::FIND_BAR_NARROW_THRESHOLD {
            let content_w = panel_rect.width() - head.pad_x * 2.0;
            let remaining_after_chips = (content_w - chips_row_w - 12.0).max(0.0);
            match expected {
                OlderHistoryNotice::Short => {
                    assert!(
                        full_notice_w > remaining_after_chips + 0.5 && short_notice_w <= remaining_after_chips + 0.5,
                        "width={panel_w}: expected short notice fit (remaining={remaining_after_chips}, full={full_notice_w}, short={short_notice_w})"
                    );
                }
                OlderHistoryNotice::None => {
                    assert!(
                        short_notice_w > remaining_after_chips + 0.5,
                        "width={panel_w}: expected neither notice to fit (remaining={remaining_after_chips}, short={short_notice_w})"
                    );
                }
                OlderHistoryNotice::Full => {}
            }
        }

        let find_state = &app.panel_render_caches.conversation_finds[&panel_id];
        assert_eq!(
            find_state.chips_drawn_count(),
            FindScope::ALL.len(),
            "width={panel_w}: older-history notice must never push out or cut a scope chip"
        );
        assert_eq!(
            find_state.older_history_notice(),
            expected,
            "width={panel_w}: unexpected older-history notice variant"
        );
    }
}
