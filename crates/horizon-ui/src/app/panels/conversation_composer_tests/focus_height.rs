//! Full-window `HorizonApp` regression tests for composer focus height,
//! single-source layout parity, multi-panel idle quiescence, short-panel
//! clamping, and press-release button stability.

use std::fmt::Write as _;
use std::time::Duration;

use egui::{Event, Pos2, Rect};
use horizon_core::{PanelId, PanelKind, PanelView, RunningPrograms};

use super::{
    HorizonApp, IDLE_CLAUDE_TRANSCRIPT, QUESTION_SINGLE_FIXTURE, VIEWPORT, WORKING_CLAUDE_TRANSCRIPT,
    add_capturing_panel, app_with_flag, find_text_rect, frame, raw_input, run_app_frame_with_input, take_writes,
    wait_for_doc,
};
use crate::app::keep_running::CloseAsk;
use crate::app::test_support::{enter_idle_rest, isolate_startup_background_workers, settle_startup_background_work};
use crate::conversation_composer::{ComposerWidgetState, FieldText};
use crate::conversation_view::style::text_layout;

const COMPOSER_TOP_GAP: f32 = 4.0;
const COMPOSER_BOTTOM_MARGIN: f32 = 12.0;

pub(super) fn panel_field_text(ctx: &egui::Context, app: &HorizonApp, panel_id: PanelId) -> FieldText {
    let view = &app.panel_render_caches.conversation_views[&panel_id];
    let body_width = view.last_scroll_rect().width();
    FieldText::for_body_size(text_layout(body_width, 1.0).body_size, ctx.pixels_per_point())
}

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
fn is_casting_poll_source(loc: &str) -> bool {
    loc.contains("app/casting/capture.rs")
}

#[cfg(not(target_os = "linux"))]
const fn is_casting_poll_source(_loc: &str) -> bool {
    false
}

/// Build a conversation-view `HorizonApp` isolated from unrelated startup
/// background workers via the shared test-support helper.
pub(super) fn quiet_conversation_app() -> (tempfile::TempDir, egui::Context, HorizonApp) {
    let (temp, ctx, mut app) = app_with_flag(true);
    isolate_startup_background_workers(&mut app);
    app.minimap_visible = false;
    (temp, ctx, app)
}

pub(super) fn wait_for_panels_settled(ctx: &egui::Context, app: &mut HorizonApp, panel_ids: &[PanelId]) {
    for &id in panel_ids {
        let _ = wait_for_doc(ctx, app, id);
    }
    settle_startup_background_work(app, panel_ids, |app| {
        let _ = frame(ctx, app, Vec::new());
    });
}

pub(super) fn run_idle_step(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    clock: &mut f64,
    viewport_focused: bool,
) -> Duration {
    // The frames that wait for a worker also move the time of egui. Never set it back: an
    // animation with a start in the future does not end.
    *clock = clock.max(ctx.input(|i| i.time)) + 0.25;
    let mut input = raw_input(VIEWPORT, None);
    input.time = Some(*clock);
    input.focused = viewport_focused;
    input.viewports.entry(egui::ViewportId::ROOT).or_default().focused = Some(viewport_focused);
    let out = run_app_frame_with_input(ctx, app, input);
    out.viewport_output
        .get(&egui::ViewportId::ROOT)
        .map_or(Duration::MAX, |vp| vp.repaint_delay)
}

pub(super) fn hold_image_clock(app: &mut HorizonApp, panel_id: PanelId) {
    let caches = &mut app.panel_render_caches.conversation_image_caches;
    caches.get_mut(&panel_id).expect("picture cache").hold_clock();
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
        // 76 pt head + 16 pt panel padding + 200 pt body: focused composer clamps
        // (60 < 69 pt) while why strip (34 pt) + status (28 pt) keep positive scroll height.
        [420.0, 292.0],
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

    // 1. Focus release case (testing clicking back to focus): rest height -> click grows immediately to 3 lines.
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
    assert!(app.panel_render_caches.conversation_composers[&panel_id].has_focus(&ctx));
    assert!(
        focused_rect.height() > rest_rect.height() + 30.0,
        "focus click must grow composer to 3 lines: {rest_rect:?} -> {focused_rect:?}"
    );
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
        super::delivery::finish_single_submit(&ctx, &mut app, &writes);
    }

    // 3. Very short working panel (292 pt outer -> 200 pt body): clamps focused height,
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
    enter_idle_rest(&mut app);

    let comp_before = app.panel_render_caches.conversation_composers[&conv_id]
        .last_drop_rect()
        .expect("composer rect");
    let list_before = app.panel_render_caches.conversation_views[&conv_id].last_scroll_rect();
    let settles_before = app.panel_render_caches.conversation_composers[&conv_id].reservation_settle_repaint_count();

    let rest_height = panel_field_text(&ctx, &app, conv_id).line_height;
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
            (composer.last_rendered_field_height() - rest_height).abs() < 0.01,
            "frame {idx}: expected rest height {rest_height}, got {}",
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
    let settles_before = pre_comp.reservation_settle_repaint_count();
    let _ = run_idle_step(ctx, app, clock, false);

    let field_text = panel_field_text(ctx, app, cell.panel_id);
    let line_h = field_text.line_height;
    let share_cap = (cell.body_height * 0.30).min(8.0 * line_h).max(line_h);
    let expected_focused = pre_has_focus || (active && pre_wants);
    let min_lines = if expected_focused || cell.draft_lines > 0 { 3 } else { 1 };
    let desired_lines = f32::from(u8::try_from(cell.draft_lines.max(min_lines).min(8)).expect("<= 8"));
    let expected_height = (desired_lines * line_h).min(share_cap).max(line_h);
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
        (comp.last_rendered_field_height() - expected_height).abs() < 0.5,
        "{ctx_label}: expected height {expected_height}, got {}",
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
    enter_idle_rest(app);
    let mut pending_short: Option<(usize, Duration)> = None;
    for step in 0..steps {
        let delay = run_idle_step(ctx, app, clock, viewport_focused);
        if let Some((prev_step, prev_delay)) = pending_short.take() {
            assert_only_background_host_poll(ctx, prev_step, prev_delay, label);
        }
        if delay.is_zero() {
            let prev_causes = ctx.repaint_causes();
            let next_delay = run_idle_step(ctx, app, clock, viewport_focused);
            let step_causes = ctx.repaint_causes();
            panic!(
                "{label}: immediate repaint on idle step {step} (prev_causes={prev_causes:?}, step_causes={step_causes:?}, next_delay={next_delay:?})"
            );
        }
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
    enter_idle_rest(app);
    let mut prev: Option<(usize, Duration)> = None;
    for step in 0..steps {
        let delay = run_idle_step(ctx, app, clock, viewport_focused);
        if let Some((prev_step, prev_delay)) = prev.take() {
            assert_home_repaint_causes_quiet(&ctx.repaint_causes(), prev_step, prev_delay, label);
        }
        if delay.is_zero() {
            let prev_causes = ctx.repaint_causes();
            let next_delay = run_idle_step(ctx, app, clock, viewport_focused);
            let step_causes = ctx.repaint_causes();
            panic!(
                "{label}: immediate repaint on idle step {step} (prev_causes={prev_causes:?}, step_causes={step_causes:?}, next_delay={next_delay:?})"
            );
        }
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
    // and any startup background work to settle, then verify zero extra idle repaints.
    let idle_vp_focused = !active;
    settle_startup_background_work(app, &[cell.panel_id], |app| {
        let _ = run_idle_step(ctx, app, clock, idle_vp_focused);
    });
    for _ in 0..3 {
        let _ = run_idle_step(ctx, app, clock, idle_vp_focused);
    }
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
        let view = &app.panel_render_caches.conversation_views[&panel_id];
        let body_top = view.why_strip().last_strip_rect().map_or_else(
            || view.last_scroll_rect().min.y,
            |rect| rect.min.y + crate::app::PANEL_PADDING,
        );
        let comp_bottom = app.panel_render_caches.conversation_composers[&panel_id]
            .last_drop_rect()
            .expect("comp")
            .max
            .y;
        let body_height = (comp_bottom + COMPOSER_BOTTOM_MARGIN) - body_top;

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

    let rest_h = panel_field_text(&ctx, &app, p3).line_height;
    let focused_min_h = 3.0 * rest_h;
    // Verify the 3-line focused height on p3 and 1-line rest height on unfocused panels.
    let c3 = &app.panel_render_caches.conversation_composers[&p3];
    assert!(
        c3.has_focus(&ctx) && !c3.wants_focus(),
        "p3 focus state unexpected: has_focus={} wants={} board_focused={:?}",
        c3.has_focus(&ctx),
        c3.wants_focus(),
        app.board.focused
    );
    assert!((c3.last_rendered_field_height() - focused_min_h).abs() < 0.01);
    assert_list_flush_above_composer(&app, p3, "focused panel 3");

    for (label, id) in [("unfocused panel 1", p1), ("unfocused panel 2", p2)] {
        let c = &app.panel_render_caches.conversation_composers[&id];
        assert!(
            !c.has_focus(&ctx) && c.wants_focus(),
            "{label}: pending focus stays armed"
        );
        assert!((c.last_rendered_field_height() - rest_h).abs() < 0.01);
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
        if delay < Duration::from_millis(20) {
            let prev_causes = ctx.repaint_causes();
            let _ = run_idle_step(&ctx, &mut app, &mut clock, true);
            let frame_causes = ctx.repaint_causes();
            panic!(
                "3-panel active idle frame {idx} spun immediate repaint: {delay:?} \
                 (prev_causes={prev_causes:?}, frame_causes={frame_causes:?})"
            );
        }
    }

    for (idx, id) in [p1, p2, p3].iter().enumerate() {
        let c = &app.panel_render_caches.conversation_composers[id];
        assert_eq!(c.reservation_settle_repaint_count(), settles_start[idx]);
        assert_eq!(c.field_settle_repaint_count(), 0);
    }

    // Switching focus to panel 2 grows panel 2 to 3 lines and collapses panel 3 cleanly on the same frame.
    app.focus_panel_and_sync_composer(p2);
    let _ = run_idle_step(&ctx, &mut app, &mut clock, false);
    assert!(app.panel_render_caches.conversation_composers[&p2].has_focus(&ctx));
    assert!(
        (app.panel_render_caches.conversation_composers[&p2].last_rendered_field_height() - focused_min_h).abs() < 0.01
    );
    assert!((app.panel_render_caches.conversation_composers[&p3].last_rendered_field_height() - rest_h).abs() < 0.01);
    assert!((app.panel_render_caches.conversation_composers[&p1].last_rendered_field_height() - rest_h).abs() < 0.01);
    for id in [p1, p2, p3] {
        assert_list_flush_above_composer(&app, id, "after focus switch to panel 2");
    }
}

#[test]
fn idle_assert_drains_armed_frame_stats_refresh_from_prior_activity() {
    let (_temp, ctx, mut app) = quiet_conversation_app();
    let (panel_id, _) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [760.0, 520.0],
    );
    wait_for_panels_settled(&ctx, &mut app, &[panel_id]);
    let mut clock = ctx.input(|i| i.time) + 1.0;
    for _ in 0..2 {
        let _ = run_idle_step(&ctx, &mut app, &mut clock, false);
    }

    // Arm `frame_stats.idle_refresh_after` as if a continuous scroll animation
    // ended ~204 ms ago, so `1100 ms - since_run - 16.7 ms` lands under the
    // 900 ms idle threshold on the very first idle step.
    let now = std::time::Instant::now();
    let run_start = now.checked_sub(Duration::from_millis(220)).unwrap_or(now);
    let run_end = run_start + Duration::from_millis(16);
    app.frame_stats.record_frame(run_start, false);
    app.frame_stats.record_frame(run_end, true);
    assert!(
        app.frame_stats
            .idle_refresh_after(now)
            .is_some_and(|delay| delay < Duration::from_millis(900)),
        "precondition: armed frame_stats refresh must be shorter than the 900 ms idle threshold"
    );

    assert_idle_steps_quiet(
        &ctx,
        &mut app,
        &mut clock,
        false,
        24,
        Duration::from_millis(900),
        "after armed frame_stats refresh",
    );
}
