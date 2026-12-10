//! Full-window `HorizonApp` regression tests for composer focus height,
//! single-source layout parity, multi-panel idle quiescence, short-panel
//! clamping, and press-release button stability.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use egui::{Event, Pos2, Rect};
use horizon_core::{PanelId, PanelKind, PanelView, PickupList, RunningPrograms};

use super::{
    HorizonApp, IDLE_CLAUDE_TRANSCRIPT, QUESTION_SINGLE_FIXTURE, VIEWPORT, WORKING_CLAUDE_TRANSCRIPT,
    add_capturing_panel, app_with_flag, find_text_rect, frame, raw_input, run_app_frame_with_input, take_writes,
    wait_for_doc,
};
use crate::app::attention::AttentionState;
use crate::app::frame_stats::FrameStats;
use crate::app::keep_running::CloseAsk;
use crate::app::session_pickup::SessionPickup;
use crate::conversation_composer::{ComposerWidgetState, composer_field_layout};

pub(super) const REST_HEIGHT: f32 = 21.0;
pub(super) const FOCUSED_MIN_HEIGHT: f32 = 63.0;
const COMPOSER_TOP_GAP: f32 = 4.0;
const COMPOSER_BOTTOM_MARGIN: f32 = 12.0;

fn long_claude_transcript() -> String {
    let mut out = String::from("\x1b[?2004h");
    for idx in 1..=12 {
        let _ = write!(
            out,
            "\u{276f} Question turn {idx}: check the harbour tide table offset for Oslo.\r\n\r\n\
             \u{23fa} Turn {idx} verified: the Oslo tide table shifts by one hour on 25 October.\r\n\r\n"
        );
    }
    out.push_str(
        "────────────────────────────────────────────────────\r\n\
         ❯ \r\n\
         ────────────────────────────────────────────────────\r\n",
    );
    out
}

pub(super) fn pointer_step(pos: Pos2, pressed: bool) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        },
    ]
}

#[cfg(target_os = "linux")]
pub(super) fn casting_settled(app: &HorizonApp) -> bool {
    !app.casting.pairing_loading() && !app.casting.claims_outstanding()
}

#[cfg(not(target_os = "linux"))]
pub(super) const fn casting_settled(_app: &HorizonApp) -> bool {
    true
}

#[cfg(target_os = "linux")]
fn is_casting_poll_source(loc: &str) -> bool {
    loc.contains("app/casting/capture.rs")
}

#[cfg(not(target_os = "linux"))]
const fn is_casting_poll_source(_loc: &str) -> bool {
    false
}

/// Build a conversation-view `HorizonApp` isolated from unrelated host
/// background discovery threads (`remote_hosts` SSH/Tailscale discovery,
/// `session_pickup` store scan, and `attention` ledger polling) whose detached
/// post-send `ctx.request_repaint()` calls otherwise race against tight
/// headless idle-repaint loops under CPU load.
pub(super) fn quiet_conversation_app() -> (tempfile::TempDir, egui::Context, HorizonApp) {
    let (temp, ctx, mut app) = app_with_flag(true);
    app.root_viewport_stabilizer = None;
    app.minimap_visible = false;
    app.remote_hosts_last_refresh = Some(Instant::now());
    app.session_pickup = SessionPickup::with_list(PickupList::default());
    app.attention = AttentionState::default();
    (temp, ctx, app)
}

pub(super) fn wait_for_panels_settled(ctx: &egui::Context, app: &mut HorizonApp, panel_ids: &[PanelId]) {
    for &id in panel_ids {
        let _ = wait_for_doc(ctx, app, id);
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let _ = frame(ctx, app, Vec::new());
        let conv_settled = panel_ids.iter().all(|&id| {
            app.board
                .panel(id)
                .is_some_and(|panel| panel.conversation().current().is_some() && panel.conversation_is_settled())
        });
        let bg_settled = !app.remote_browser_credentials.is_busy()
            && !app.named_secrets.is_busy()
            && !app.browser_create_host.io.busy()
            && !app.session_pickup.is_pending()
            && !app.remote_hosts_refresh_in_flight
            && !app.attention.reads()
            && casting_settled(app);
        if conv_settled && bg_settled {
            // Wait until the conversation worker has also finished any trailing
            // repaint hook after delivering its last BuildOutcome.
            assert!(
                app.conversation_worker.wait_until_idle(Duration::from_secs(5)),
                "timed out waiting for conversation worker to finish repaint hooks"
            );
            let drained_late_build = panel_ids.iter().any(|&id| {
                app.board
                    .panel_mut(id)
                    .is_some_and(|panel| panel.conversation_mut().poll())
            });
            if drained_late_build {
                continue;
            }
            app.settle_browser_host_io();
            app.last_panel_output_at = None;
            app.frame_stats = FrameStats::default();
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for panels to settle");
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub(super) fn run_idle_step(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    clock: &mut f64,
    viewport_focused: bool,
) -> Duration {
    *clock += 0.25;
    let mut input = raw_input(VIEWPORT, None);
    input.time = Some(*clock);
    input.focused = viewport_focused;
    input.viewports.entry(egui::ViewportId::ROOT).or_default().focused = Some(viewport_focused);
    let out = run_app_frame_with_input(ctx, app, input);
    out.viewport_output
        .get(&egui::ViewportId::ROOT)
        .map_or(Duration::MAX, |vp| vp.repaint_delay)
}

pub(super) fn assert_list_above_composer(app: &HorizonApp, panel_id: PanelId, context: &str) {
    let conv = &app.panel_render_caches.conversation_views[&panel_id];
    let composer = &app.panel_render_caches.conversation_composers[&panel_id];
    let list_rect = conv.last_scroll_rect();
    let comp_rect = composer.last_drop_rect().expect("composer rect");
    assert!(
        list_rect.max.y <= comp_rect.min.y + 0.5,
        "{context}: transcript ({list_rect:?}) overlapped composer ({comp_rect:?})"
    );
}

pub(super) fn assert_list_flush_above_composer(app: &HorizonApp, panel_id: PanelId, context: &str) {
    assert_list_above_composer(app, panel_id, context);
    let conv = &app.panel_render_caches.conversation_views[&panel_id];
    let composer = &app.panel_render_caches.conversation_composers[&panel_id];
    let list_rect = conv.last_scroll_rect();
    let comp_rect = composer.last_drop_rect().expect("composer rect");
    let gap = comp_rect.min.y - list_rect.max.y;
    assert!(
        gap <= COMPOSER_TOP_GAP + 1.5,
        "{context}: unexpected {gap:.1} pt gap between transcript and composer (list={list_rect:?}, comp={comp_rect:?})"
    );
}

fn assert_button_stable_across_click(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    id: PanelId,
    label: &str,
    get_rect: impl Fn(&ComposerWidgetState) -> Option<Rect>,
) {
    let rect_now = |app: &HorizonApp| get_rect(&app.panel_render_caches.conversation_composers[&id]).expect("btn");
    let before = rect_now(app);
    let pos = before.center();
    for (phase, pressed) in [("press", true), ("release", false)] {
        let _ = frame(ctx, app, pointer_step(pos, pressed));
        let now = rect_now(app);
        assert!(
            (now.min.y - before.min.y).abs() < 0.5 && (now.max.y - before.max.y).abs() < 0.5,
            "{label}: moved on {phase} {before:?} -> {now:?}"
        );
    }
}

fn rect_eq(a: Rect, b: Rect) -> bool {
    (a.min.x - b.min.x).abs() < 0.01
        && (a.min.y - b.min.y).abs() < 0.01
        && (a.max.x - b.max.x).abs() < 0.01
        && (a.max.y - b.max.y).abs() < 0.01
}

fn assert_short_working_panel_clamp_and_stop_stability(ctx: &egui::Context, app: &mut HorizonApp, focused_rect: Rect) {
    let (short_id, short_writes) = add_capturing_panel(
        app,
        PanelKind::Claude,
        WORKING_CLAUDE_TRANSCRIPT,
        [40.0, -280.0],
        [420.0, 250.0],
    );
    let _ = wait_for_doc(ctx, app, short_id);
    for focused in [true, false] {
        app.board.panel_mut(short_id).expect("panel").stop_guard_mut().reset();
        let comp = app
            .panel_render_caches
            .conversation_composers
            .get_mut(&short_id)
            .expect("composer");
        comp.draft.text.clear();
        if focused {
            comp.request_focus();
        } else {
            comp.release_focus(ctx);
        }
        let _ = frame(ctx, app, Vec::new());
        let _ = frame(ctx, app, Vec::new());
        // Working panels display the live status row between the scroll list and composer.
        assert_list_above_composer(app, short_id, "very short panel");
        let short_rect = app.panel_render_caches.conversation_composers[&short_id]
            .last_drop_rect()
            .expect("short");
        if focused {
            assert!(short_rect.height() < focused_rect.height());
        }
        assert!(
            app.panel_render_caches.conversation_views[&short_id]
                .last_scroll_rect()
                .height()
                > 0.0
        );
        let _ = take_writes(&short_writes);
        assert_button_stable_across_click(
            ctx,
            app,
            short_id,
            "Stop",
            ComposerWidgetState::last_stop_button_screen_rect,
        );
        assert_eq!(take_writes(&short_writes), vec![b"\x1b".to_vec()]);
    }
}

#[test]
fn horizon_app_focus_height_short_panel_and_press_release_stability() {
    let transcript = long_claude_transcript();
    let (_temp, ctx, mut app) = quiet_conversation_app();
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        transcript.as_bytes(),
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);

    // 1. Focus release case (testing clicking back to focus): rest height -> click grows immediately.
    {
        let comp = app
            .panel_render_caches
            .conversation_composers
            .get_mut(&panel_id)
            .expect("composer");
        comp.draft.text.clear();
        comp.release_focus(&ctx);
    }
    let rest_out = frame(&ctx, &mut app, Vec::new());
    let rest_rect = app.panel_render_caches.conversation_composers[&panel_id]
        .last_drop_rect()
        .expect("rest");
    let click_pos = find_text_rect(&rest_out, "Message the agent")
        .expect("placeholder")
        .center();
    let mut click = pointer_step(click_pos, true);
    click.extend(pointer_step(click_pos, false));
    let focus_out = frame(&ctx, &mut app, click);
    let focused_rect = app.panel_render_caches.conversation_composers[&panel_id]
        .last_drop_rect()
        .expect("focused");
    assert!(focused_rect.height() > rest_rect.height() + 30.0);
    assert_list_flush_above_composer(&app, panel_id, "after focus click");
    let last_row = find_text_rect(&focus_out, "Turn 12 verified").expect("last row visible");
    let placeholder = find_text_rect(&focus_out, "Message the agent").expect("focused placeholder");
    assert!(last_row.max.y <= placeholder.min.y);

    // 2. Send press-release keeps Send rect fixed (focused and unfocused) and submits.
    for focused in [true, false] {
        let comp = app
            .panel_render_caches
            .conversation_composers
            .get_mut(&panel_id)
            .expect("composer");
        comp.draft.set_text("Inspect harbour status").expect("valid");
        if focused {
            comp.request_focus();
        } else {
            comp.release_focus(&ctx);
        }
        let _ = frame(&ctx, &mut app, Vec::new());
        let _ = take_writes(&writes);
        assert_button_stable_across_click(
            &ctx,
            &mut app,
            panel_id,
            "Send",
            ComposerWidgetState::last_send_button_screen_rect,
        );
        assert!(!take_writes(&writes).is_empty());
    }

    // 3. Very short working panel (250 pt outer -> ~168 pt body): clamps focused height below 3 lines,
    //    leaves both status line and transcript visible, and keeps Stop fixed across press and release.
    assert_short_working_panel_clamp_and_stop_stability(&ctx, &mut app, focused_rect);
}

#[test]
fn unfocused_panel_with_pending_focus_request_has_stable_split_and_zero_idle_repaints() {
    let (_temp, ctx, mut app) = quiet_conversation_app();

    // Create the Conversation panel first, then focus a separate Shell panel so the Conversation
    // panel starts unfocused while keeping its default `wants_initial_focus == true` (no `release_focus`).
    let (conv_id, _) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [560.0, 520.0],
    );
    let (shell_id, _) = add_capturing_panel(&mut app, PanelKind::Shell, b"$ ", [640.0, 40.0], [420.0, 520.0]);
    app.board.focus(shell_id);
    // Also exercise the view-switch path that re-arms `wants_initial_focus` while unfocused.
    app.sync_composer_focus_for_view(&ctx, conv_id, PanelView::Conversation);

    wait_for_panels_settled(&ctx, &mut app, &[conv_id]);

    let mut clock = ctx.input(|i| i.time) + 1.0;
    for _ in 0..3 {
        let _ = run_idle_step(&ctx, &mut app, &mut clock, true);
    }
    app.last_panel_output_at = None;
    app.frame_stats = FrameStats::default();

    let comp_before = app.panel_render_caches.conversation_composers[&conv_id]
        .last_drop_rect()
        .expect("composer rect");
    let list_before = app.panel_render_caches.conversation_views[&conv_id].last_scroll_rect();
    let settles_before = app.panel_render_caches.conversation_composers[&conv_id].reservation_settle_repaint_count();

    let mut pending_short: Option<(usize, Duration)> = None;
    for idx in 0..60 {
        let delay = run_idle_step(&ctx, &mut app, &mut clock, true);
        if let Some((prev_idx, prev_delay)) = pending_short.take() {
            assert_only_background_host_poll(&ctx, prev_idx, prev_delay, "unfocused pending focus");
        }
        let composer = &app.panel_render_caches.conversation_composers[&conv_id];
        let conv = &app.panel_render_caches.conversation_views[&conv_id];
        assert!(composer.wants_focus(), "frame {idx}: pending focus stays armed");
        assert!(
            !composer.has_focus(&ctx),
            "frame {idx}: unfocused panel must not hold focus"
        );
        assert!(
            (composer.last_rendered_field_height() - REST_HEIGHT).abs() < 0.01,
            "frame {idx}: expected rest height {REST_HEIGHT}, got {}",
            composer.last_rendered_field_height()
        );
        let comp_rect = composer.last_drop_rect().expect("composer rect");
        let list_rect = conv.last_scroll_rect();
        assert!(rect_eq(comp_rect, comp_before), "frame {idx}: composer rect drifted");
        assert!(rect_eq(list_rect, list_before), "frame {idx}: split rect drifted");
        assert_list_flush_above_composer(&app, conv_id, "unfocused pending focus");
        assert!(
            !delay.is_zero(),
            "frame {idx}: immediate repaint while idle (prev_causes={:?})",
            ctx.repaint_causes()
        );
        if delay < Duration::from_millis(900) {
            pending_short = Some((idx, delay));
        }
    }
    if let Some((prev_idx, prev_delay)) = pending_short {
        let _ = run_idle_step(&ctx, &mut app, &mut clock, true);
        assert_only_background_host_poll(&ctx, prev_idx, prev_delay, "unfocused pending focus");
    }
    let composer = &app.panel_render_caches.conversation_composers[&conv_id];
    assert_eq!(composer.reservation_settle_repaint_count(), settles_before);
    assert_eq!(composer.field_settle_repaint_count(), 0);
}

struct MatrixCell<'a> {
    card_open: bool,
    panel_id: PanelId,
    shell_id: PanelId,
    body_height: f32,
    panel_focused: bool,
    interactive: bool,
    wants_initial_focus: bool,
    view_just_switched: bool,
    draft_label: &'static str,
    draft_text: &'a str,
    draft_lines: usize,
}

fn assert_matrix_cell(ctx: &egui::Context, app: &mut HorizonApp, clock: &mut f64, cell: &MatrixCell<'_>) {
    // Prepare `wants_initial_focus == false` naturally (never call `release_focus`):
    // consume pending focus while active, then move board focus away if needed.
    app.keep_running.ask = None;
    if !cell.wants_initial_focus && !cell.view_just_switched {
        app.focus_panel_and_sync_composer(cell.panel_id);
        let _ = run_idle_step(ctx, app, clock, false);
    }

    if cell.view_just_switched {
        if let Some(panel) = app.board.panel_mut(cell.panel_id) {
            panel.set_view(PanelView::Terminal);
        }
        app.sync_composer_focus_for_view(ctx, cell.panel_id, PanelView::Terminal);
        let _ = run_idle_step(ctx, app, clock, false);
        if let Some(panel) = app.board.panel_mut(cell.panel_id) {
            panel.set_view(PanelView::Conversation);
        }
        app.sync_composer_focus_for_view(ctx, cell.panel_id, PanelView::Conversation);
    }

    app.board.focus(if cell.panel_focused {
        cell.panel_id
    } else {
        cell.shell_id
    });
    app.keep_running.ask = (!cell.interactive).then(|| CloseAsk {
        running: RunningPrograms::default(),
        from_menu: false,
        remember: false,
    });
    if let Some(comp) = app.panel_render_caches.conversation_composers.get_mut(&cell.panel_id) {
        comp.draft.set_text(cell.draft_text).expect("valid");
        if cell.wants_initial_focus {
            comp.request_focus();
        }
    }

    let active = cell.panel_focused && cell.interactive;
    let pre_comp = &app.panel_render_caches.conversation_composers[&cell.panel_id];
    let pre_has_focus = active && pre_comp.has_focus(ctx);
    let pre_wants = pre_comp.wants_focus();
    assert_eq!(
        pre_wants,
        cell.wants_initial_focus || cell.view_just_switched,
        "matrix setup wants_initial_focus mismatch"
    );
    let expected_focused = pre_has_focus || (active && pre_wants);
    let settles_before = pre_comp.reservation_settle_repaint_count();
    let _ = run_idle_step(ctx, app, clock, false);

    let expected_layout = composer_field_layout(expected_focused, cell.draft_lines, cell.body_height);
    let comp = &app.panel_render_caches.conversation_composers[&cell.panel_id];
    let ctx_label = format!(
        "card={} focused={} interactive={} wants={} switched={} draft={}",
        cell.card_open,
        cell.panel_focused,
        cell.interactive,
        cell.wants_initial_focus,
        cell.view_just_switched,
        cell.draft_label
    );
    assert!(
        (comp.last_rendered_field_height() - expected_layout.height).abs() < 0.5,
        "{ctx_label}: expected height {}, got {}",
        expected_layout.height,
        comp.last_rendered_field_height()
    );
    assert_list_flush_above_composer(app, cell.panel_id, &ctx_label);
    let settle_delta = comp.reservation_settle_repaint_count() - settles_before;
    if cell.card_open {
        assert!(
            settle_delta <= 1,
            "{ctx_label}: card notice wrap allowed at most 1 settle repaint, got {settle_delta}"
        );
    } else {
        assert_eq!(
            settle_delta, 0,
            "{ctx_label}: prediction disagreed with render on the same frame"
        );
    }

    assert_matrix_cell_idle(ctx, app, clock, cell, active, &ctx_label);
}

pub(super) fn assert_idle_steps_quiet(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    clock: &mut f64,
    viewport_focused: bool,
    steps: usize,
    min_delay: Duration,
    label: &str,
) {
    let mut pending_short: Option<(usize, Duration)> = None;
    for step in 0..steps {
        let delay = run_idle_step(ctx, app, clock, viewport_focused);
        if let Some((prev_step, prev_delay)) = pending_short.take() {
            assert_only_background_host_poll(ctx, prev_step, prev_delay, label);
        }
        assert!(
            !delay.is_zero(),
            "{label}: immediate repaint on idle step {step} (prev_causes={:?})",
            ctx.repaint_causes()
        );
        if delay < min_delay {
            pending_short = Some((step, delay));
        }
    }
    if let Some((prev_step, prev_delay)) = pending_short {
        let _ = run_idle_step(ctx, app, clock, viewport_focused);
        assert_only_background_host_poll(ctx, prev_step, prev_delay, label);
    }
}

fn assert_only_background_host_poll(ctx: &egui::Context, step: usize, delay: Duration, label: &str) {
    let causes = ctx.repaint_causes();
    let only_host_poll = !causes.is_empty()
        && causes.iter().all(|cause| {
            let loc = format!("{cause:?}").replace('\\', "/");
            loc.contains("app/lifecycle.rs") || is_casting_poll_source(&loc)
        });
    assert!(
        only_host_poll,
        "{label}: unexpected idle repaint on step {step} (delay={delay:?}, causes={causes:?})"
    );
}

pub(super) fn assert_home_repaint_causes_quiet(
    causes: &[egui::RepaintCause],
    step: usize,
    delay: Duration,
    label: &str,
) {
    let only_bg = causes.iter().all(|cause| {
        let loc = format!("{cause:?}").replace('\\', "/");
        loc.contains("app/lifecycle.rs")
            || loc.contains("app/sync/home_ctrl.rs")
            || loc.contains("app/mod.rs")
            || is_casting_poll_source(&loc)
    });
    assert!(
        only_bg,
        "{label}: unexpected repaint cause on step {step} (delay={delay:?}, causes={causes:?})"
    );
    if delay < Duration::from_millis(200) {
        let has_casting_poll = causes.iter().any(|cause| {
            let loc = format!("{cause:?}").replace('\\', "/");
            is_casting_poll_source(&loc)
        });
        assert!(
            has_casting_poll,
            "{label}: short repaint on step {step} without casting poll (delay={delay:?}, causes={causes:?})"
        );
    }
}

pub(super) fn assert_home_mode_idle_steps_quiet(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    clock: &mut f64,
    viewport_focused: bool,
    steps: usize,
    label: &str,
) {
    let mut prev: Option<(usize, Duration)> = None;
    for step in 0..steps {
        let delay = run_idle_step(ctx, app, clock, viewport_focused);
        if let Some((prev_step, prev_delay)) = prev.take() {
            assert_home_repaint_causes_quiet(&ctx.repaint_causes(), prev_step, prev_delay, label);
        }
        assert!(
            !delay.is_zero(),
            "{label}: immediate repaint on idle step {step} (prev_causes={:?})",
            ctx.repaint_causes()
        );
        prev = Some((step, delay));
    }
    if let Some((prev_step, prev_delay)) = prev {
        let _ = run_idle_step(ctx, app, clock, viewport_focused);
        assert_home_repaint_causes_quiet(&ctx.repaint_causes(), prev_step, prev_delay, label);
    }
}

fn assert_matrix_cell_idle(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    clock: &mut f64,
    cell: &MatrixCell<'_>,
    active: bool,
    ctx_label: &str,
) {
    // Wait for any background conversation rebuild triggered by `view_just_switched`
    // to settle, then verify zero extra idle repaints.
    let idle_vp_focused = !active;
    if cell.view_just_switched {
        let deadline = Instant::now() + Duration::from_secs(5);
        while app
            .board
            .panel(cell.panel_id)
            .is_some_and(|panel| !panel.conversation_is_settled())
        {
            assert!(Instant::now() < deadline, "{ctx_label}: conversation failed to settle");
            let _ = run_idle_step(ctx, app, clock, idle_vp_focused);
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    assert!(
        app.conversation_worker.wait_until_idle(Duration::from_secs(5)),
        "{ctx_label}: conversation worker did not finish repaint hooks"
    );
    for _ in 0..3 {
        let _ = run_idle_step(ctx, app, clock, idle_vp_focused);
    }
    app.last_panel_output_at = None;
    app.frame_stats = FrameStats::default();
    let settles_after_warmup =
        app.panel_render_caches.conversation_composers[&cell.panel_id].reservation_settle_repaint_count();
    assert_idle_steps_quiet(
        ctx,
        app,
        clock,
        idle_vp_focused,
        4,
        Duration::from_millis(900),
        ctx_label,
    );
    assert_eq!(
        app.panel_render_caches.conversation_composers[&cell.panel_id].reservation_settle_repaint_count(),
        settles_after_warmup,
        "{ctx_label}: idle frames must never fire reservation settle repaints"
    );
}

#[test]
fn focus_height_matrix_predicted_equals_rendered_same_frame_and_zero_idle_repaints() {
    let (_temp, ctx, mut app) = quiet_conversation_app();

    let (shell_id, _) = add_capturing_panel(&mut app, PanelKind::Shell, b"$ ", [40.0, 620.0], [320.0, 220.0]);
    let (plain_id, _) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [560.0, 520.0],
    );
    let q_bytes = QUESTION_SINGLE_FIXTURE.replace('\n', "\r\n");
    let (card_id, _) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        q_bytes.as_bytes(),
        [640.0, 40.0],
        [560.0, 520.0],
    );
    app.board.focus(shell_id);
    wait_for_panels_settled(&ctx, &mut app, &[plain_id, card_id]);

    let mut clock = ctx.input(|i| i.time) + 1.0;
    for _ in 0..3 {
        let _ = run_idle_step(&ctx, &mut app, &mut clock, false);
    }

    let twenty_lines = (1..=20)
        .map(|n| format!("Draft line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let drafts: [(&'static str, &str, usize); 3] = [
        ("empty", "", 0),
        ("3-lines", "Line one\nLine two\nLine three", 3),
        ("20-lines", &twenty_lines, 20),
    ];

    for (card_open, panel_id) in [(false, plain_id), (true, card_id)] {
        let list_top = app.panel_render_caches.conversation_views[&panel_id]
            .last_scroll_rect()
            .min
            .y;
        let comp_bottom = app.panel_render_caches.conversation_composers[&panel_id]
            .last_drop_rect()
            .expect("comp")
            .max
            .y;
        let body_height = (comp_bottom + COMPOSER_BOTTOM_MARGIN) - list_top;

        for panel_focused in [false, true] {
            for interactive in [false, true] {
                for wants_initial_focus in [false, true] {
                    for view_just_switched in [false, true] {
                        for &(draft_label, draft_text, draft_lines) in &drafts {
                            let cell = MatrixCell {
                                card_open,
                                panel_id,
                                shell_id,
                                body_height,
                                panel_focused,
                                interactive,
                                wants_initial_focus,
                                view_just_switched,
                                draft_label,
                                draft_text,
                                draft_lines,
                            };
                            assert_matrix_cell(&ctx, &mut app, &mut clock, &cell);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn multiple_conversation_panels_with_one_focused_produce_zero_idle_repaints() {
    let (_temp, ctx, mut app) = quiet_conversation_app();

    // Three fresh Conversation panels on the canvas; none have `release_focus` called.
    // On startup, `focus_workspace` focuses the last panel (`p3`), leaving `p1` and `p2`
    // unfocused with their default `wants_initial_focus == true`.
    let (p1, _) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [20.0, 40.0],
        [380.0, 500.0],
    );
    let (p2, _) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [430.0, 40.0],
        [380.0, 500.0],
    );
    let (p3, _) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [840.0, 40.0],
        [380.0, 500.0],
    );
    wait_for_panels_settled(&ctx, &mut app, &[p1, p2, p3]);

    let mut clock = ctx.input(|i| i.time) + 1.0;
    for _ in 0..4 {
        let _ = run_idle_step(&ctx, &mut app, &mut clock, false);
    }
    app.last_panel_output_at = None;
    app.frame_stats = FrameStats::default();

    // Verify exact focused/unfocused heights and no empty band under unfocused panels.
    let c3 = &app.panel_render_caches.conversation_composers[&p3];
    assert!(
        c3.has_focus(&ctx) && !c3.wants_focus(),
        "p3 focus state unexpected: has_focus={} wants={} board_focused={:?}",
        c3.has_focus(&ctx),
        c3.wants_focus(),
        app.board.focused
    );
    assert!((c3.last_rendered_field_height() - FOCUSED_MIN_HEIGHT).abs() < 0.01);
    assert_list_flush_above_composer(&app, p3, "focused panel 3");

    for (label, id) in [("unfocused panel 1", p1), ("unfocused panel 2", p2)] {
        let c = &app.panel_render_caches.conversation_composers[&id];
        assert!(
            !c.has_focus(&ctx) && c.wants_focus(),
            "{label}: pending focus stays armed"
        );
        assert!((c.last_rendered_field_height() - REST_HEIGHT).abs() < 0.01);
        assert_list_flush_above_composer(&app, id, label);
    }

    let settles_start: Vec<usize> = [p1, p2, p3]
        .iter()
        .map(|id| app.panel_render_caches.conversation_composers[id].reservation_settle_repaint_count())
        .collect();

    // 60 idle frames with viewport unfocused: zero composer repaints across all 3 panels.
    assert_idle_steps_quiet(
        &ctx,
        &mut app,
        &mut clock,
        false,
        60,
        Duration::from_millis(900),
        "3-panel inactive idle",
    );

    // 60 idle frames with viewport active (1 panel focused): zero immediate repaints (caret blink only).
    for idx in 0..60 {
        let delay = run_idle_step(&ctx, &mut app, &mut clock, true);
        assert!(
            delay >= Duration::from_millis(20),
            "3-panel active idle frame {idx} spun immediate repaint: {delay:?}"
        );
    }

    for (idx, id) in [p1, p2, p3].iter().enumerate() {
        let c = &app.panel_render_caches.conversation_composers[id];
        assert_eq!(c.reservation_settle_repaint_count(), settles_start[idx]);
        assert_eq!(c.field_settle_repaint_count(), 0);
    }

    // Switching focus to panel 2 grows panel 2 and collapses panel 3 cleanly on the same frame.
    app.focus_panel_and_sync_composer(p2);
    let _ = run_idle_step(&ctx, &mut app, &mut clock, false);
    assert!(
        (app.panel_render_caches.conversation_composers[&p2].last_rendered_field_height() - FOCUSED_MIN_HEIGHT).abs()
            < 0.01
    );
    assert!(
        (app.panel_render_caches.conversation_composers[&p3].last_rendered_field_height() - REST_HEIGHT).abs() < 0.01
    );
    assert!(
        (app.panel_render_caches.conversation_composers[&p1].last_rendered_field_height() - REST_HEIGHT).abs() < 0.01
    );
    for id in [p1, p2, p3] {
        assert_list_flush_above_composer(&app, id, "after focus switch to panel 2");
    }
}
