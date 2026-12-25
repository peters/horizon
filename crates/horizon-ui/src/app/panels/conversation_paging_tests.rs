//! Full-app integration tests for S5 paged conversation history:
//! - multi-page prefetch, once-per-page non-looping top arrival, far-page
//!   release on return to live bottom, reload on return, and zero idle repaints;
//! - live-tail isolation (`ConversationSource::current()` stays tail-only while
//!   `history_view()` is rendered);
//! - PTY width reflow with `coordinates_preserved == true` restoring the saved
//!   anchor via bounded `request_page_containing` steps;
//! - PTY width reflow with `coordinates_preserved == false` returning cleanly
//!   to newest messages;
//! - user scroll cancellation during an active width-reflow restore;
//! - away/remote sync panels skipping local S5 paging.

use std::fmt::Write as _;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use egui::{Event, FullOutput, Modifiers, MouseWheelUnit, TouchPhase, Vec2, ViewportId};
use horizon_core::{
    CONVERSATION_MIN_BUILD_INTERVAL, CanvasViewState, ConversationPtyWidthMode, HistoryGenerationChangeReason, Panel,
    PanelContent, PanelId, PanelKind, RuntimeState, StartupDecision, Terminal,
};

use super::super::HorizonApp;
use super::super::bootstrap::configure_fonts;
use super::super::test_support::{
    fixture_config, isolate_startup_background_workers, raw_input, run_app_frame_with_input,
    settle_startup_background_work, test_app_with_config_and_startup,
};
use super::conversation_paging::{drive_conversation_paging_post_show, history_extent_input};
use crate::conversation_view::{ConversationViewOutput, HistoryExtentInput};

mod reflow;
mod why_link;

pub(super) const VIEWPORT: [f32; 2] = [1280.0, 820.0];

pub(super) fn build_synthetic_claude_history(prefix: &str, start_turn: usize, count: usize) -> Vec<u8> {
    let mut out = String::with_capacity(count * 260);
    for turn in start_turn..start_turn + count {
        let _ = write!(
            out,
            "\x1b[38;2;228;233;244m\u{276f} {prefix} turn {turn:04}: inspect tide-pool gauge calibration.\r\n\
             \r\n\
             \u{23fa} Basin {prefix}-{turn:04} summary: coastal sensor array readings stay nominal.\r\n\
               {prefix} Channel A-{turn:04}: 1.42 m steady tide level.\r\n\
               {prefix} Channel B-{turn:04}: salinity 34.1 psu steady.\r\n\
               {prefix} Channel C-{turn:04}: barometric pressure 1014 hPa.\r\n\r\n"
        );
    }
    out.into_bytes()
}

pub(super) fn setup_paged_app(turns: usize, cols: u16) -> (tempfile::TempDir, egui::Context, HorizonApp, PanelId) {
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
    let payload = build_synthetic_claude_history("harbour", 1, turns);
    let terminal = Terminal::new_static(36, cols, 6_000, false, &payload, false);
    let panel_id = PanelId(1);
    let mut panel = Panel::from_content(panel_id, ws, PanelKind::Claude, PanelContent::Terminal(terminal));
    panel.layout.position = [40.0, 40.0];
    panel.layout.size = [820.0, 620.0];
    app.board.panels.push(panel);
    app.board.workspace_mut(ws).expect("workspace").add_panel(panel_id);
    app.board.focus(panel_id);
    (temp, ctx, app, panel_id)
}

fn step_app_frame(ctx: &egui::Context, app: &mut HorizonApp, clock: &mut f64, events: Vec<Event>) -> FullOutput {
    *clock += 1.0 / 60.0;
    let mut input = raw_input(VIEWPORT, None);
    input.time = Some(*clock);
    input.events = events;
    run_app_frame_with_input(ctx, app, input)
}

pub(super) fn settle_paged_app(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId, clock: &mut f64) {
    // Drain any in-flight page jobs and reflow restores first.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let _ = step_app_frame(ctx, app, clock, Vec::new());
        let busy = app.board.panel(panel_id).is_some_and(|panel| {
            panel.conversation().current().is_none()
                || panel.conversation().is_page_job_in_flight()
                || panel.conversation().is_awaiting_post_reset_tail()
                || !panel.conversation_is_settled()
        });
        let restore_active = app
            .panel_render_caches
            .conversation_views
            .get(&panel_id)
            .is_some_and(|view| view.paging_state().reflow_restore.is_some());
        if !busy && !restore_active && app.conversation_worker.wait_until_idle(Duration::from_millis(50)) {
            let drained = app
                .board
                .panel_mut(panel_id)
                .is_some_and(|panel| panel.conversation_mut().poll());
            if !drained {
                break;
            }
        }
        assert!(Instant::now() < deadline, "timed out settling paged conversation");
        std::thread::sleep(Duration::from_millis(10));
    }
    settle_startup_background_work(app, &[panel_id], |app| {
        let _ = step_app_frame(ctx, app, clock, Vec::new());
    });
}

fn assert_app_idle_zero_repaints(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    panel_id: PanelId,
    clock: &mut f64,
    label: &str,
) {
    // Step past egui's ~0.2 s floating scrollbar fade-out timer.
    for _ in 0..4 {
        *clock += 0.5;
        let _ = step_app_frame(ctx, app, clock, Vec::new());
    }
    let immediate_wakes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let wakes_cb = std::sync::Arc::clone(&immediate_wakes);
    ctx.set_request_repaint_callback(move |info| {
        if info.delay.is_zero() {
            wakes_cb.fetch_add(1, Ordering::Relaxed);
        }
    });
    for step in 0..4 {
        *clock += 0.5;
        let out = step_app_frame(ctx, app, clock, Vec::new());
        let delay = out
            .viewport_output
            .get(&ViewportId::ROOT)
            .map_or(Duration::MAX, |vp| vp.repaint_delay);
        assert!(
            delay > Duration::ZERO,
            "{label}: idle step {step} requested immediate continuous repaint (delay={delay:?})"
        );
        let view = app.panel_render_caches.conversation_views.get(&panel_id).expect("view");
        assert_eq!(
            view.last_frame_offscreen_premeasures(),
            0,
            "{label}: idle step {step} ran offscreen pre-measures"
        );
        assert!(
            !app.board
                .panel(panel_id)
                .expect("panel")
                .conversation()
                .is_page_job_in_flight(),
            "{label}: idle step {step} scheduled a page job while idle"
        );
    }
    assert_eq!(
        immediate_wakes.load(Ordering::Relaxed),
        0,
        "{label}: immediate repaint or background repaint hook fired while idle"
    );
}

pub(super) fn scroll_to_top_and_wait_for_all_pages(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    panel_id: PanelId,
    clock: &mut f64,
    min_older_pages: usize,
) {
    app.panel_render_caches
        .conversation_views
        .get_mut(&panel_id)
        .expect("view")
        .set_scroll_offset_y(0.0);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let _ = step_app_frame(ctx, app, clock, Vec::new());
        let reached_top = app.board.panel(panel_id).is_some_and(|panel| {
            !panel.conversation().has_more_history_above()
                && !panel.conversation().is_page_job_in_flight()
                && panel.conversation().older_page_count() >= min_older_pages
        });
        if reached_top {
            break;
        }
        assert!(Instant::now() < deadline, "timed out prefetching pages to grid top");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_preserved_reflow_restore(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    panel_id: PanelId,
    clock: &mut f64,
    gen_before_reflow: u64,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let _ = step_app_frame(ctx, app, clock, Vec::new());
        let gen_now = app
            .board
            .panel(panel_id)
            .expect("panel")
            .conversation()
            .history_generation();
        let restore_done = app
            .panel_render_caches
            .conversation_views
            .get(&panel_id)
            .is_some_and(|v| v.paging_state().reflow_restore.is_none());
        let settled = app.board.panel(panel_id).is_some_and(|p| {
            !p.conversation().is_awaiting_post_reset_tail()
                && !p.conversation().is_page_job_in_flight()
                && p.conversation_is_settled()
        });
        if gen_now > gen_before_reflow && restore_done && settled {
            break;
        }
        assert!(Instant::now() < deadline, "timed out restoring after width reflow");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_unpreserved_reflow(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId, clock: &mut f64) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let _ = step_app_frame(ctx, app, clock, Vec::new());
        let saw_unpreserved = app
            .board
            .panel(panel_id)
            .expect("panel")
            .conversation()
            .last_history_generation_change()
            .is_some_and(|c| c.reason == HistoryGenerationChangeReason::WidthReflow && !c.coordinates_preserved);
        if saw_unpreserved && app.board.panel(panel_id).expect("panel").conversation_is_settled() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out observing unpreserved width reflow"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn paged_prefetch_loads_to_top_once_per_page_releases_at_live_bottom_and_reloads_on_return() {
    let (_temp, ctx, mut app, panel_id) = setup_paged_app(320, 100);
    let mut clock = 1.0_f64;

    settle_paged_app(&ctx, &mut app, panel_id, &mut clock);

    let tail_block_count = {
        let panel = app.board.panel(panel_id).expect("panel");
        assert_eq!(panel.conversation().older_page_count(), 0);
        assert!(panel.conversation().has_more_history_above());
        assert!(panel.conversation().unloaded_older_rows() > 500);
        panel.conversation().current().expect("tail doc").blocks.len()
    };
    {
        let view = app.panel_render_caches.conversation_views.get(&panel_id).expect("view");
        assert!(view.is_following_tail());
        assert!(view.top_reserve_height() > 1_000.0);
    }
    assert_app_idle_zero_repaints(&ctx, &mut app, panel_id, &mut clock, "initial_live_tail");

    // Scroll to the top of the unloaded reserve: prefetch steps page by page until Turn 1 loads.
    scroll_to_top_and_wait_for_all_pages(&ctx, &mut app, panel_id, &mut clock, 2);
    settle_paged_app(&ctx, &mut app, panel_id, &mut clock);

    // Live tail isolation (I4): current() stays tail-only while history_view() holds all loaded pages.
    let gen_at_top = {
        let panel = app.board.panel(panel_id).expect("panel");
        let cur = panel.conversation().current().expect("current tail");
        let hist = panel.conversation().history_view().expect("history view");
        assert_eq!(cur.blocks.len(), tail_block_count);
        assert!(
            hist.document.blocks.len() > cur.blocks.len() + 100,
            "history view must hold older pages while current() stays tail-only"
        );
        assert_eq!(panel.conversation().unloaded_older_rows(), 0);
        panel.conversation().history_generation()
    };
    {
        let view = app.panel_render_caches.conversation_views.get(&panel_id).expect("view");
        assert_eq!(view.top_reserve_height(), 0.0);
        assert!(!view.is_following_tail());
    }

    // No loop at the top: steady idle frames leave generation untouched and request zero repaints.
    assert_app_idle_zero_repaints(&ctx, &mut app, panel_id, &mut clock, "settled_at_top");
    assert_eq!(
        app.board
            .panel(panel_id)
            .expect("panel")
            .conversation()
            .history_generation(),
        gen_at_top,
        "must not re-trigger paging at grid top"
    );

    // Return to live bottom: far older pages release and view returns cleanly to tail.
    app.panel_render_caches
        .conversation_views
        .get_mut(&panel_id)
        .expect("view")
        .jump_to_latest();
    settle_paged_app(&ctx, &mut app, panel_id, &mut clock);
    {
        let panel = app.board.panel(panel_id).expect("panel");
        assert_eq!(
            panel.conversation().older_page_count(),
            0,
            "returning to live bottom must release older pages"
        );
        assert!(!panel.conversation().has_older_history_loaded());
        assert!(panel.conversation().has_more_history_above());
    }
    assert_app_idle_zero_repaints(&ctx, &mut app, panel_id, &mut clock, "returned_to_live_bottom");

    // Scroll back to top a second time: released pages load cleanly again.
    scroll_to_top_and_wait_for_all_pages(&ctx, &mut app, panel_id, &mut clock, 2);
}

fn pin_mid_history_older_block(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    panel_id: PanelId,
    clock: &mut f64,
) -> horizon_conversation::BlockId {
    let target_older_block = {
        let panel = app.board.panel(panel_id).expect("panel");
        let hist = panel.conversation().history_view().expect("hist");
        let tail_start = panel
            .conversation()
            .loaded_page_ranges()
            .last()
            .expect("tail")
            .start_line;
        hist.document
            .blocks
            .iter()
            .find(|b| b.id.line() > 150 && b.id.line() + 200 < tail_start)
            .expect("older block")
            .id
    };
    let scheduled = app
        .panel_render_caches
        .conversation_views
        .get_mut(&panel_id)
        .expect("view")
        .scroll_to_block(target_older_block, crate::conversation_view::BlockAlign::Top);
    assert_eq!(scheduled, crate::conversation_view::ScrollToBlock::Scheduled);
    settle_paged_app(ctx, app, panel_id, clock);
    assert_eq!(
        app.panel_render_caches
            .conversation_views
            .get(&panel_id)
            .expect("view")
            .paging_state()
            .last_reading_anchor
            .map(|anchor| anchor.block_id),
        Some(target_older_block)
    );
    target_older_block
}

#[test]
fn width_reflow_preserved_coordinates_restores_anchor_and_broken_coordinates_returns_to_latest() {
    let (_temp, ctx, mut app, panel_id) = setup_paged_app(300, 140);
    app.board.panel_mut(panel_id).expect("panel").layout.size = [1180.0, 620.0];
    let mut clock = 1.0_f64;

    settle_paged_app(&ctx, &mut app, panel_id, &mut clock);

    // Load all older pages and scroll onto a mid-history older block.
    scroll_to_top_and_wait_for_all_pages(&ctx, &mut app, panel_id, &mut clock, 1);
    settle_paged_app(&ctx, &mut app, panel_id, &mut clock);
    let target_older_block = pin_mid_history_older_block(&ctx, &mut app, panel_id, &mut clock);

    // Case 1: PTY column width change with preserved coordinates (wide panel -> narrower panel).
    let gen_before_reflow = app
        .board
        .panel(panel_id)
        .expect("panel")
        .conversation()
        .history_generation();
    let cols_before = app
        .board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .cols();
    assert!(
        cols_before > horizon_core::CONVERSATION_MIN_PTY_COLS,
        "expected wide panel cols ({cols_before}) above min floor"
    );
    app.board.panel_mut(panel_id).expect("panel").layout.size = [1040.0, 620.0];
    let _ = step_app_frame(&ctx, &mut app, &mut clock, Vec::new());
    std::thread::sleep(CONVERSATION_MIN_BUILD_INTERVAL + Duration::from_millis(20));

    wait_for_preserved_reflow_restore(&ctx, &mut app, panel_id, &mut clock, gen_before_reflow);
    settle_paged_app(&ctx, &mut app, panel_id, &mut clock);

    {
        let view = app.panel_render_caches.conversation_views.get(&panel_id).expect("view");
        assert!(
            !view.is_following_tail(),
            "preserved-coordinate width reflow must restore older reading position, not jump to bottom"
        );
        let restored = view
            .paging_state()
            .last_reading_anchor
            .expect("restored reading anchor")
            .block_id;
        assert!(
            restored.line().abs_diff(target_older_block.line()) <= 12,
            "restored block {restored:?} drifted far from saved anchor {target_older_block:?}"
        );
    }
    assert_app_idle_zero_repaints(&ctx, &mut app, panel_id, &mut clock, "after_preserved_reflow_restore");

    // Case 2: PTY width reflow where coordinates are NOT preserved -> return to newest messages.
    {
        let panel = app.board.panel_mut(panel_id).expect("panel");
        panel.layout.size = [820.0, 620.0];
        let terminal = panel.terminal_mut().expect("terminal");
        let cur_rows = terminal.rows();
        assert!(terminal.cols() > horizon_core::CONVERSATION_MIN_PTY_COLS);
        terminal.feed_static_bytes(b"\x1bc\x1b[3J");
        let fresh = build_synthetic_claude_history("rewrapped", 1, 20);
        terminal.feed_static_bytes(&fresh);
        terminal.resize_immediately(cur_rows, horizon_core::CONVERSATION_MIN_PTY_COLS, 8, 16);
    }
    std::thread::sleep(CONVERSATION_MIN_BUILD_INTERVAL + Duration::from_millis(20));

    wait_for_unpreserved_reflow(&ctx, &mut app, panel_id, &mut clock);
    settle_paged_app(&ctx, &mut app, panel_id, &mut clock);

    {
        let panel = app.board.panel(panel_id).expect("panel");
        let view = app.panel_render_caches.conversation_views.get(&panel_id).expect("view");
        assert_eq!(panel.conversation().older_page_count(), 0);
        assert!(
            view.is_following_tail(),
            "unpreserved-coordinate width reflow must return to newest messages"
        );
        assert!(view.paging_state().reflow_restore.is_none());
    }
    assert_app_idle_zero_repaints(&ctx, &mut app, panel_id, &mut clock, "after_unpreserved_reflow");
}

#[test]
fn user_scroll_cancels_in_flight_width_reflow_restore() {
    let (_temp, ctx, mut app, panel_id) = setup_paged_app(260, 100);
    let mut clock = 1.0_f64;

    settle_paged_app(&ctx, &mut app, panel_id, &mut clock);

    // Scroll up into tail, then simulate an armed reflow restore and send a wheel scroll.
    let view = app
        .panel_render_caches
        .conversation_views
        .get_mut(&panel_id)
        .expect("view");
    let mid = view.top_reserve_height() + 500.0;
    view.set_scroll_offset_y(mid);
    let _ = step_app_frame(&ctx, &mut app, &mut clock, Vec::new());
    let panel_rect = app
        .visible_panel_geometry_for_canvas_view(app.canvas_rect(&ctx), None)
        .into_iter()
        .find(|(id, _)| *id == panel_id)
        .expect("visible panel geometry")
        .1
        .screen_rect;
    app.panel_render_caches
        .conversation_views
        .get_mut(&panel_id)
        .expect("view")
        .paging_state_mut()
        .reflow_restore = Some(crate::conversation_view::ReflowRestoreState {
        target_line: 10,
        steps_taken: 0,
        sync_retries: 0,
    });

    let center = panel_rect.center();
    let _ = step_app_frame(
        &ctx,
        &mut app,
        &mut clock,
        vec![
            Event::PointerMoved(center),
            Event::MouseWheel {
                source: egui::MouseWheelSource::Unknown,
                unit: MouseWheelUnit::Point,
                delta: Vec2::new(0.0, 120.0),
                phase: TouchPhase::Move,
                modifiers: Modifiers::NONE,
            },
        ],
    );

    assert!(
        app.panel_render_caches
            .conversation_views
            .get(&panel_id)
            .expect("view")
            .paging_state()
            .reflow_restore
            .is_none(),
        "user scroll must cancel an active reflow restore immediately"
    );
}

#[test]
fn remote_sync_away_panel_without_history_capability_ignores_paging_and_top_reserve() {
    let (_temp, ctx, mut app, panel_id) = setup_paged_app(240, 100);
    let mut clock = 1.0_f64;

    settle_paged_app(&ctx, &mut app, panel_id, &mut clock);

    let panel = app.board.panel(panel_id).expect("panel");
    assert!(panel.conversation().has_more_history_above());
    assert_eq!(
        history_extent_input(panel, None, true),
        HistoryExtentInput::default(),
        "remote/away panel without a synced history snapshot must not expose local top reserve"
    );

    let gen_before = panel.conversation().history_generation();
    let doc = panel.conversation().current().expect("doc");
    let mut view = crate::conversation_view::ConversationView::new(999);
    let fake_out = ConversationViewOutput {
        is_at_bottom: false,
        request_older_history: true,
        ..ConversationViewOutput::default()
    };
    let _ = ctx.run_ui(raw_input(VIEWPORT, None), |ui| {
        let panel_mut = app.board.panel_mut(panel_id).expect("panel");
        drive_conversation_paging_post_show(
            ui,
            panel_mut,
            &app.conversation_worker,
            &mut view,
            &doc,
            &fake_out,
            None,
            false,
        );
    });
    // Without remote_sync, drive_conversation_paging_post_show drives local paging; with a remote
    // snapshot that has has_more_above = false, history_extent_input exposes zero top reserve.
    let no_more_snap = horizon_core::sync::RemoteConversationSnapshot {
        status: horizon_core::sync::RemoteConversationStatus::Document(doc),
        stream_epoch: 1,
        needs_resync: false,
        history_document: None,
        history_gap_start: None,
        history_generation: 0,
        has_more_above: false,
        unloaded_older_rows: 0,
        loaded_history_rows: 0,
        loading_older: false,
        full_generation: 0,
        approval_open: false,
        prompt_suggestion: None,
        unobserved_since: None,
    };
    let panel_after = app.board.panel(panel_id).expect("panel");
    assert_eq!(
        history_extent_input(panel_after, Some(&no_more_snap), true),
        HistoryExtentInput::default(),
        "remote/away panel without older history must not expose local top reserve"
    );
    assert_eq!(panel_after.conversation().history_generation(), gen_before);
}

#[test]
fn twenty_page_history_enforces_page_window_and_reloads_released_gap_on_scroll_back() {
    let mut cfg = fixture_config();
    cfg.features.conversation_view = true;
    cfg.features.conversation_pty_width = ConversationPtyWidthMode::Fixed;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &cfg,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    ctx.set_fonts(configure_fonts());
    isolate_startup_background_workers(&mut app);
    app.canvas_view = CanvasViewState::default();

    let ws = app.board.create_workspace("tide-pool");
    // 1,650 turns x ~7 lines = ~11,550 lines (~22 pages of 512 lines > 16-page window).
    let payload = build_synthetic_claude_history("window", 1, 1_650);
    let terminal = Terminal::new_static(36, 120, 14_000, false, &payload, false);
    let panel_id = PanelId(1);
    let mut panel = Panel::from_content(panel_id, ws, PanelKind::Claude, PanelContent::Terminal(terminal));
    panel.layout.position = [40.0, 40.0];
    panel.layout.size = [820.0, 620.0];
    app.board.panels.push(panel);
    app.board.workspace_mut(ws).expect("workspace").add_panel(panel_id);
    app.board.focus(panel_id);

    let mut clock = 1.0_f64;
    settle_paged_app(&ctx, &mut app, panel_id, &mut clock);

    // Park at top (y = 0) and let prefetch walk all ~22 pages up to Turn 1.
    app.panel_render_caches
        .conversation_views
        .get_mut(&panel_id)
        .expect("view")
        .set_scroll_offset_y(0.0);

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let _ = step_app_frame(&ctx, &mut app, &mut clock, Vec::new());
        let panel = app.board.panel(panel_id).expect("panel");
        assert!(
            panel.conversation().older_page_count() <= horizon_conversation::MAX_LOADED_HISTORY_PAGES,
            "resident older pages {} exceeded 16-page window",
            panel.conversation().older_page_count()
        );
        if !panel.conversation().has_more_history_above() && !panel.conversation().is_page_job_in_flight() {
            break;
        }
        assert!(Instant::now() < deadline, "timed out walking 22-page transcript to top");
        std::thread::sleep(Duration::from_millis(5));
    }
    settle_paged_app(&ctx, &mut app, panel_id, &mut clock);

    // Reaching Turn 1 across >16 pages leaves a released middle gap before the tail.
    let gap_right_before = {
        let panel = app.board.panel(panel_id).expect("panel");
        assert_eq!(
            panel.conversation().older_page_count(),
            horizon_conversation::MAX_LOADED_HISTORY_PAGES
        );
        panel
            .conversation()
            .loaded_page_ranges()
            .windows(2)
            .find(|w| w[0].end_line < w[1].start_line)
            .map(|w| w[1].start_line)
            .expect("expected a released middle gap after walking >16 pages")
    };

    // Scroll down to the seam block on the right edge of the released gap:
    // S5 gap reload must pull the released page back in while staying <= 16 pages.
    let seam_block = {
        let panel = app.board.panel(panel_id).expect("panel");
        let hist = panel.conversation().history_view().expect("hist");
        hist.document
            .blocks
            .iter()
            .find(|b| b.id.line() >= gap_right_before)
            .expect("seam block")
            .id
    };
    let scheduled = app
        .panel_render_caches
        .conversation_views
        .get_mut(&panel_id)
        .expect("view")
        .scroll_to_block(seam_block, crate::conversation_view::BlockAlign::Top);
    assert_eq!(scheduled, crate::conversation_view::ScrollToBlock::Scheduled);

    let reload_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let _ = step_app_frame(&ctx, &mut app, &mut clock, Vec::new());
        let panel = app.board.panel(panel_id).expect("panel");
        assert!(panel.conversation().older_page_count() <= horizon_conversation::MAX_LOADED_HISTORY_PAGES);
        let reloaded = panel
            .conversation()
            .loaded_page_ranges()
            .iter()
            .any(|r| r.contains_line(gap_right_before.saturating_sub(1)));
        if reloaded && !panel.conversation().is_page_job_in_flight() {
            break;
        }
        assert!(
            Instant::now() < reload_deadline,
            "timed out reloading released middle gap"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    settle_paged_app(&ctx, &mut app, panel_id, &mut clock);
    assert_app_idle_zero_repaints(&ctx, &mut app, panel_id, &mut clock, "after_gap_reload");
}
