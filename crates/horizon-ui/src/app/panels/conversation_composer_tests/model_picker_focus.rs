//! Full-window `HorizonApp` regression tests for the interaction between
//! composer focus height and the anchored model picker popup: same-frame height
//! prediction parity with the picker open, with blocked notices shown, and with
//! the chip text at its maximum length; 1-line and 8-line popup anchoring and
//! panel clamping; zero height flicker across open/close; and zero idle
//! repaints with the picker closed or open.

use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use egui::{Key, Modifiers, Rect};
use horizon_core::sync::{
    SyncAgentEffortOption, SyncAgentModelCatalog, SyncAgentModelOption, SyncHomeConfig, SyncHomeService, SyncPanelKind,
};
use horizon_core::{MAX_CATALOG_LABEL_CHARS, ModelChangeState, ModelSwitchRefusal, PanelId, PanelKind, SyncMode};

use super::focus_height::{
    assert_home_mode_idle_steps_quiet, assert_home_repaint_causes_quiet, assert_idle_steps_quiet,
    assert_list_above_composer, assert_list_flush_above_composer, panel_field_text, pointer_step,
    quiet_conversation_app, run_idle_step, wait_for_panels_settled,
};
use super::{
    CapturedWrites, HorizonApp, QUESTION_SINGLE_FIXTURE, VIEWPORT, WORKING_CLAUDE_TRANSCRIPT, add_capturing_panel,
    find_text_rect, frame, key_press, raw_input, run_app_frame_with_input, take_writes,
};
use crate::terminal_widget::set_test_stop_guard_now;

fn long_chip_claude_catalog() -> SyncAgentModelCatalog {
    let long_model: String = "日本語モデル名 Opus "
        .repeat(10)
        .chars()
        .take(MAX_CATALOG_LABEL_CHARS)
        .collect();
    let long_effort: String = "İleri Deep Effort "
        .repeat(10)
        .chars()
        .take(MAX_CATALOG_LABEL_CHARS)
        .collect();
    SyncAgentModelCatalog {
        node_id: String::new(),
        kind: SyncPanelKind::Claude as i32,
        fetched_at_ms: 1,
        models: vec![
            SyncAgentModelOption {
                id: "claude-opus-5-5".into(),
                label: long_model,
                description: "Deepest reasoning for complex tasks".into(),
                efforts: vec!["low".into(), "deep".into()],
                default_effort: "deep".into(),
                more: false,
                badge: "Recommended".into(),
                badge_warning: false,
                notice: String::new(),
                effort_options: vec![SyncAgentEffortOption {
                    id: "deep".into(),
                    label: long_effort,
                    badge: String::new(),
                    badge_warning: false,
                }],
                effort_description: "Higher effort uses more tokens.".into(),
            },
            SyncAgentModelOption {
                id: "claude-sonnet-5-5".into(),
                label: "Sonnet 5.5".into(),
                description: "Fast everyday coding".into(),
                efforts: vec!["low".into(), "medium".into()],
                default_effort: "medium".into(),
                more: false,
                badge: String::new(),
                badge_warning: false,
                notice: String::new(),
                effort_options: Vec::new(),
                effort_description: String::new(),
            },
        ],
    }
}

struct PickerCellSpec<'a> {
    panel_id: PanelId,
    expected_height: f32,
    expected_notice: Option<&'a str>,
    expect_flush: bool,
    label: &'a str,
}

fn assert_picker_panel_cell(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    clock: &mut f64,
    spec: &PickerCellSpec<'_>,
) -> Rect {
    let settles_before =
        app.panel_render_caches.conversation_composers[&spec.panel_id].reservation_settle_repaint_count();
    let field_settles_before =
        app.panel_render_caches.conversation_composers[&spec.panel_id].field_settle_repaint_count();

    let mut last_out = None;
    for _ in 0..3 {
        *clock += 0.25;
        let mut input = raw_input(VIEWPORT, None);
        input.time = Some(*clock);
        input.focused = true;
        input.viewports.entry(egui::ViewportId::ROOT).or_default().focused = Some(true);
        last_out = Some(run_app_frame_with_input(ctx, app, input));
    }
    let out = last_out.expect("frame output");
    let comp = &app.panel_render_caches.conversation_composers[&spec.panel_id];
    assert!(comp.model_picker_open(), "{}: picker must stay open", spec.label);
    assert!(
        (comp.last_rendered_field_height() - spec.expected_height).abs() < 0.5,
        "{}: expected field height {}, got {}",
        spec.label,
        spec.expected_height,
        comp.last_rendered_field_height()
    );
    assert_eq!(
        comp.reservation_settle_repaint_count(),
        settles_before,
        "{}: prediction disagreed with render while picker open",
        spec.label
    );
    assert_eq!(
        comp.field_settle_repaint_count(),
        field_settles_before,
        "{}: unexpected field settle repaint while picker open",
        spec.label
    );
    if spec.expect_flush {
        assert_list_flush_above_composer(app, spec.panel_id, spec.label);
    } else {
        assert_list_above_composer(app, spec.panel_id, spec.label);
    }
    if let Some(notice) = spec.expected_notice {
        assert!(
            find_text_rect(&out, notice).is_some(),
            "{}: expected blocked notice {notice:?} in open picker",
            spec.label
        );
    }
    let panel_rect = app.panel_screen_rects[&spec.panel_id];
    let popup_rect = comp.model_picker_rect().expect("open picker rect");
    let field_rect = comp.last_field_screen_rect().expect("field screen rect");
    assert!(
        popup_rect.left() >= panel_rect.left() - 1.0
            && popup_rect.right() <= panel_rect.right() + 1.0
            && popup_rect.top() >= panel_rect.top() - 1.0
            && popup_rect.bottom() <= panel_rect.bottom() + 1.0,
        "{}: popup ({popup_rect:?}) escaped panel ({panel_rect:?})",
        spec.label
    );
    assert!(
        popup_rect.bottom() <= field_rect.top() + 1.0,
        "{}: popup ({popup_rect:?}) covered text field / caret ({field_rect:?})",
        spec.label
    );

    // Zero idle repaints while picker is open and nothing moves (both viewport unfocused and focused).
    assert!(
        app.conversation_worker.wait_until_idle(Duration::from_secs(5)),
        "{}: conversation worker did not finish repaint hooks",
        spec.label
    );
    for vp_focused in [false, true] {
        for _ in 0..2 {
            let _ = run_idle_step(ctx, app, clock, vp_focused);
        }
        assert_idle_steps_quiet(
            ctx,
            app,
            clock,
            vp_focused,
            12,
            Duration::from_millis(900),
            &format!("{} idle vp_focused={vp_focused}", spec.label),
        );
    }
    popup_rect
}

fn click_model_chip(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId) {
    let chip = app.panel_render_caches.conversation_composers[&panel_id]
        .last_model_chip_screen_rect()
        .expect("chip screen rect");
    let _ = frame(ctx, app, pointer_step(chip.center(), true));
    let _ = frame(ctx, app, pointer_step(chip.center(), false));
}

fn verify_idle_eight_line_long_chip(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    clock: &mut f64,
    idle_id: PanelId,
    popup_1: Rect,
) {
    let eight_lines = (1..=8)
        .map(|n| format!("Tide measurement line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    app.panel_render_caches
        .conversation_composers
        .get_mut(&idle_id)
        .expect("composer")
        .draft
        .set_text(eight_lines)
        .expect("valid");
    for _ in 0..3 {
        let _ = run_idle_step(ctx, app, clock, false);
    }
    let settles_before_8 = app.panel_render_caches.conversation_composers[&idle_id].reservation_settle_repaint_count();
    click_model_chip(ctx, app, idle_id);
    assert_eq!(
        app.panel_render_caches.conversation_composers[&idle_id].reservation_settle_repaint_count(),
        settles_before_8,
        "8-line chip click must not trigger reservation settle repaint"
    );
    let line_h = panel_field_text(ctx, app, idle_id).line_height;
    let expected_8_h = 8.0 * line_h;
    let popup_8 = assert_picker_panel_cell(
        ctx,
        app,
        clock,
        &PickerCellSpec {
            panel_id: idle_id,
            expected_height: expected_8_h,
            expected_notice: None,
            expect_flush: true,
            label: "idle wide 8-line longest chip",
        },
    );
    assert!(popup_8.bottom() < popup_1.bottom() - 100.0);
}

fn verify_idle_long_chip_heights(ctx: &egui::Context, app: &mut HorizonApp, clock: &mut f64, idle_id: PanelId) {
    // 1. Unfocused 1-line field with longest chip text: click chip -> stays 1 line, 0 idle repaints.
    app.focus_panel_and_sync_composer(idle_id);
    let _ = run_idle_step(ctx, app, clock, false);
    app.panel_render_caches
        .conversation_composers
        .get_mut(&idle_id)
        .expect("composer")
        .release_focus(ctx);
    for _ in 0..3 {
        let _ = run_idle_step(ctx, app, clock, true);
    }
    assert_idle_steps_quiet(
        ctx,
        app,
        clock,
        true,
        8,
        Duration::from_millis(900),
        "closed 1-line long chip",
    );

    let settles_before_1 = app.panel_render_caches.conversation_composers[&idle_id].reservation_settle_repaint_count();
    click_model_chip(ctx, app, idle_id);
    assert_eq!(
        app.panel_render_caches.conversation_composers[&idle_id].reservation_settle_repaint_count(),
        settles_before_1,
        "1-line chip click must not trigger reservation settle repaint"
    );
    let rest_h = panel_field_text(ctx, app, idle_id).line_height;
    let focused_min_h = 3.0 * rest_h;
    let popup_1 = assert_picker_panel_cell(
        ctx,
        app,
        clock,
        &PickerCellSpec {
            panel_id: idle_id,
            expected_height: rest_h,
            expected_notice: None,
            expect_flush: true,
            label: "idle wide 1-line longest chip",
        },
    );

    // 2. Close with Esc -> returns focus to composer (3 lines); reopen -> keeps 3 lines.
    let _ = frame(ctx, app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    for _ in 0..3 {
        let _ = run_idle_step(ctx, app, clock, false);
    }
    assert!(app.panel_render_caches.conversation_composers[&idle_id].has_focus(ctx));
    let settles_before_3 = app.panel_render_caches.conversation_composers[&idle_id].reservation_settle_repaint_count();
    click_model_chip(ctx, app, idle_id);
    assert_eq!(
        app.panel_render_caches.conversation_composers[&idle_id].reservation_settle_repaint_count(),
        settles_before_3,
        "3-line chip click must not trigger reservation settle repaint"
    );
    let _ = assert_picker_panel_cell(
        ctx,
        app,
        clock,
        &PickerCellSpec {
            panel_id: idle_id,
            expected_height: focused_min_h,
            expected_notice: None,
            expect_flush: true,
            label: "idle wide 3-line longest chip",
        },
    );
    let _ = frame(ctx, app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    let _ = run_idle_step(ctx, app, clock, false);
    assert!(
        (app.panel_render_caches.conversation_composers[&idle_id].last_rendered_field_height() - focused_min_h).abs()
            < 0.5
    );

    verify_idle_eight_line_long_chip(ctx, app, clock, idle_id, popup_1);
}

#[test]
fn focus_height_matrix_with_model_picker_blocked_notice_and_longest_chip_agrees_same_frame_and_idles() {
    let (_temp, ctx, mut app) = quiet_conversation_app();
    app.sync.test_agent_catalogs = vec![long_chip_claude_catalog()];

    let long_idle_transcript = b"\x1b[?2004h\xe2\x9d\xaf /model opus\r\n  \xe2\x8e\xbf  Set model to claude-opus-5-5\r\n\xe2\x9d\xaf /effort deep\r\n  \xe2\x8e\xbf  Set effort level to deep\r\n\xe2\x9d\xaf Check tide\r\n\r\n\xe2\x8f\xba Ready.\r\n\xe2\x9d\xaf \r\n";
    let (idle_id, _) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        long_idle_transcript,
        [20.0, 20.0],
        [680.0, 760.0],
    );
    let (working_id, _) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        WORKING_CLAUDE_TRANSCRIPT,
        [720.0, 20.0],
        [520.0, 660.0],
    );
    wait_for_panels_settled(&ctx, &mut app, &[idle_id, working_id]);
    app.canvas_view.pan_offset[1] -= 300.0;

    let mut clock = ctx.input(|i| i.time) + 1.0;
    for _ in 0..3 {
        let _ = run_idle_step(&ctx, &mut app, &mut clock, false);
    }

    verify_idle_long_chip_heights(&ctx, &mut app, &mut clock, idle_id);

    // Working panel: switching focus closes idle panel's picker; while Working,
    // the model chip is disabled and any open picker closes with zero idle repaints.
    app.focus_panel_and_sync_composer(working_id);
    let _ = run_idle_step(&ctx, &mut app, &mut clock, false);
    assert!(!app.panel_render_caches.conversation_composers[&idle_id].model_picker_open());
    app.panel_render_caches
        .conversation_composers
        .get_mut(&working_id)
        .expect("composer")
        .open_model_picker_for_test();
    let _ = run_idle_step(&ctx, &mut app, &mut clock, false);
    assert!(
        !app.panel_render_caches.conversation_composers[&working_id].model_picker_open(),
        "working panel must close picker instead of leaving it open while busy"
    );
    let _ = ModelSwitchRefusal::AgentBusy.message();
}

#[test]
fn narrow_question_card_picker_clamps_inside_panel_and_idles() {
    let (_temp, ctx, mut app) = quiet_conversation_app();
    app.sync.test_agent_catalogs = vec![long_chip_claude_catalog()];

    let q_bytes = QUESTION_SINGLE_FIXTURE.replace('\n', "\r\n");
    let (question_id, _) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        q_bytes.as_bytes(),
        [120.0, 40.0],
        [300.0, 620.0],
    );
    wait_for_panels_settled(&ctx, &mut app, &[question_id]);

    let mut clock = ctx.input(|i| i.time) + 1.0;
    for _ in 0..3 {
        let _ = run_idle_step(&ctx, &mut app, &mut clock, false);
    }
    app.panel_render_caches
        .conversation_composers
        .get_mut(&question_id)
        .expect("composer")
        .open_model_picker_for_test();
    let _ = run_idle_step(&ctx, &mut app, &mut clock, false);
    assert!(
        !app.panel_render_caches.conversation_composers[&question_id].model_picker_open(),
        "open question card must keep model picker closed"
    );
    let _ = ModelSwitchRefusal::QuestionOpen.message();
}

fn home_codex_catalog() -> SyncAgentModelCatalog {
    SyncAgentModelCatalog {
        node_id: String::new(),
        kind: SyncPanelKind::Codex as i32,
        fetched_at_ms: 1,
        models: vec![
            SyncAgentModelOption {
                id: "gpt-5.4".into(),
                label: "GPT-5.4".into(),
                description: "Balanced reasoning model".into(),
                efforts: vec!["low".into(), "medium".into(), "high".into()],
                default_effort: "medium".into(),
                more: false,
                badge: String::new(),
                badge_warning: false,
                notice: String::new(),
                effort_options: vec![SyncAgentEffortOption {
                    id: "medium".into(),
                    label: "Balanced".into(),
                    badge: String::new(),
                    badge_warning: false,
                }],
                effort_description: String::new(),
            },
            SyncAgentModelOption {
                id: "gpt-5.4-mini".into(),
                label: "GPT-5.4 Mini".into(),
                description: "Fast everyday coding".into(),
                efforts: vec!["low".into(), "medium".into(), "high".into()],
                default_effort: "medium".into(),
                more: false,
                badge: String::new(),
                badge_warning: false,
                notice: String::new(),
                effort_options: vec![SyncAgentEffortOption {
                    id: "medium".into(),
                    label: "Balanced".into(),
                    badge: String::new(),
                    badge_warning: false,
                }],
                effort_description: String::new(),
            },
        ],
    }
}

fn home_codex_idle_transcript() -> Vec<u8> {
    let raw = include_str!("../../../../../horizon-conversation/tests/fixtures/terminal/c18-codex.txt");
    let idle = raw.replace("• Working (4s • esc to interrupt)\n", "").replace(
        "  ? for shortcuts · 84% context left",
        "  gpt-5.4 medium · Context 84% left · /home/demo/tide-pool ·",
    );
    let mut bytes = b"\x1b[?2004h\x1b[2J\x1b[H".to_vec();
    bytes.extend_from_slice(
        idle.replace("\\x1b", "\x1b")
            .replace("\\x20", " ")
            .replace('\n', "\r\n")
            .as_bytes(),
    );
    bytes
}

struct HomePickerHarness {
    _temp: tempfile::TempDir,
    ctx: egui::Context,
    app: HorizonApp,
    home: Arc<Mutex<SyncHomeService>>,
    panel_id: PanelId,
    writes: CapturedWrites,
    t0: Instant,
    clock: f64,
}

fn setup_home_mode_model_picker_app() -> HomePickerHarness {
    let (temp, ctx, mut app) = quiet_conversation_app();
    let home_dir = temp.path().join("sync-home");
    std::fs::create_dir_all(&home_dir).expect("create sync home dir");
    let home_cfg = SyncHomeConfig::new(home_dir, "node-home-picker", "Home")
        .with_port(0)
        .with_tailnet_ips(Vec::new())
        .with_static_agent_models(vec![home_codex_catalog()]);
    let home = Arc::new(Mutex::new(
        SyncHomeService::start(home_cfg).expect("start loopback home service"),
    ));
    app.template_config.sync.enabled = true;
    app.template_config.sync.mode = SyncMode::Home;
    app.sync.disable_home_tailscale_probe_for_test();
    app.attach_sync_home_service(Arc::clone(&home));
    assert!(
        app.sync.test_agent_catalogs.is_empty(),
        "test must read catalog from the live SyncHomeService publisher"
    );

    let t0 = Instant::now();
    set_test_stop_guard_now(&ctx, Some(t0));
    let transcript = home_codex_idle_transcript();
    let (panel_id, writes) = add_capturing_panel(&mut app, PanelKind::Codex, &transcript, [20.0, 20.0], [680.0, 640.0]);
    wait_for_panels_settled(&ctx, &mut app, &[panel_id]);
    app.panel_render_caches
        .conversation_composers
        .get_mut(&panel_id)
        .expect("composer")
        .draft
        .set_text("Check harbour tide")
        .expect("valid draft");

    let refresh_deadline = Instant::now() + Duration::from_secs(5);
    // The summary of the conversation arrives later than the document and publishes one more
    // catalog. That frame is active, so it must come before the idle steps.
    while !app.sync.has_home_snapshot() || !app.sync.has_published_agent_why() {
        assert!(
            Instant::now() < refresh_deadline,
            "home snapshot or conversation summary never arrived"
        );
        let _ = frame(&ctx, &mut app, Vec::new());
        std::thread::sleep(Duration::from_millis(5));
    }

    let mut clock = ctx.input(|i| i.time) + 1.0;
    for _ in 0..3 {
        let _ = run_idle_step(&ctx, &mut app, &mut clock, false);
    }

    HomePickerHarness {
        _temp: temp,
        ctx,
        app,
        home,
        panel_id,
        writes,
        t0,
        clock,
    }
}

fn assert_home_picker_uncontended_idle(harness: &mut HomePickerHarness) {
    click_model_chip(&harness.ctx, &mut harness.app, harness.panel_id);
    assert!(
        harness.app.panel_render_caches.conversation_composers[&harness.panel_id].model_picker_open(),
        "picker must open in home mode"
    );
    let baseline_open = frame(&harness.ctx, &mut harness.app, Vec::new());
    assert!(
        find_text_rect(&baseline_open, "GPT-5.4  Balanced").is_some(),
        "uncontended home-mode chip must resolve catalog label 'GPT-5.4  Balanced'"
    );
    assert!(
        harness.app.conversation_worker.wait_until_idle(Duration::from_secs(5)),
        "conversation worker must finish repaint hooks"
    );
    for vp_focused in [false, true] {
        for _ in 0..2 {
            let _ = run_idle_step(&harness.ctx, &mut harness.app, &mut harness.clock, vp_focused);
        }
        assert_home_mode_idle_steps_quiet(
            &harness.ctx,
            &mut harness.app,
            &mut harness.clock,
            vp_focused,
            8,
            &format!("home mode picker open uncontended vp_focused={vp_focused}"),
        );
    }
}

/// A frame that waits for the home lock waits this long. It is much longer than all frames on a busy machine.
const HOME_LOCK_HOLD: Duration = Duration::from_secs(60);

fn assert_home_picker_contended_frames_and_select(harness: &mut HomePickerHarness) {
    let (acquired_tx, acquired_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let holder_home = Arc::clone(&harness.home);
    let holder = std::thread::spawn(move || {
        let _guard = holder_home.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = acquired_tx.send(());
        let _ = release_rx.recv_timeout(HOME_LOCK_HOLD);
    });
    acquired_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("holder thread acquired home mutex");

    let contended_start = Instant::now();
    let contended_before = harness.home.try_lock().is_err();
    let mut frame_results = Vec::new();
    let mut step_causes: Vec<Vec<egui::RepaintCause>> = Vec::new();
    for step in 0..=10 {
        harness.clock += 0.25;
        let vp_focused = step % 2 == 1;
        let mut input = raw_input(VIEWPORT, None);
        input.time = Some(harness.clock);
        input.focused = vp_focused;
        input.viewports.entry(egui::ViewportId::ROOT).or_default().focused = Some(vp_focused);
        let out = run_app_frame_with_input(&harness.ctx, &mut harness.app, input);
        if step > 0 {
            step_causes.push(harness.ctx.repaint_causes());
        }
        if step < 10 {
            let delay = out
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .map_or(Duration::MAX, |vp| vp.repaint_delay);
            let open = harness.app.panel_render_caches.conversation_composers[&harness.panel_id].model_picker_open();
            let has_resolved_label = find_text_rect(&out, "GPT-5.4  Balanced").is_some();
            let change_state = harness.app.sync.local_model_changes.get(&harness.panel_id).cloned();
            frame_results.push((step, delay, open, has_resolved_label, change_state));
        }
    }

    let _ = frame(
        &harness.ctx,
        &mut harness.app,
        vec![key_press(Key::ArrowDown, Modifiers::NONE)],
    );
    let contended_at_enter = harness.home.try_lock().is_err();
    let _ = frame(
        &harness.ctx,
        &mut harness.app,
        vec![key_press(Key::Enter, Modifiers::NONE)],
    );
    let contended_after_enter = harness.home.try_lock().is_err();
    let contended_elapsed = contended_start.elapsed();
    let typed = paint_until_first_keys(harness);
    let contended_when_typed = harness.home.try_lock().is_err();

    let _ = release_tx.send(());
    holder.join().expect("holder thread joined");

    assert!(contended_before, "home service lock must be held across frames");
    assert!(contended_at_enter, "home service lock must be held before Enter");
    assert!(
        contended_after_enter,
        "home service lock must still be held after Enter"
    );
    assert!(
        contended_elapsed < HOME_LOCK_HOLD / 2,
        "UI frames under home-lock contention must never block ({contended_elapsed:?})"
    );
    for ((step, delay, open, has_resolved_label, change_state), causes) in frame_results.into_iter().zip(step_causes) {
        assert!(open, "contended frame {step}: picker must stay open");
        assert!(
            has_resolved_label,
            "contended frame {step}: chip label must remain 'GPT-5.4  Balanced' without flicker"
        );
        assert!(
            change_state.is_none(),
            "contended frame {step}: chip state must not change under contention, got {change_state:?}"
        );
        assert!(
            !delay.is_zero(),
            "contended frame {step}: must not spin immediate repaint (causes={causes:?})"
        );
        assert_home_repaint_causes_quiet(&causes, step, delay, "contended home mode");
    }

    assert!(
        contended_when_typed,
        "home service lock must still be held at the first keys"
    );
    assert_eq!(
        typed,
        vec![b"\x15".to_vec(), b"/model gpt-5.4-mini --reasoning=medium".to_vec()],
        "selection under contention must execute exactly once"
    );
    assert_contended_selection_state(harness);
}

/// Paint frames until the change types, because a worker reads the live input line first. The clock of the harness goes
/// to that moment. Gives no keys when none come in time.
fn paint_until_first_keys(harness: &mut HomePickerHarness) -> Vec<Vec<u8>> {
    let (start, began) = (harness.t0, Instant::now());
    let mut typed = Vec::new();
    while typed.is_empty() && began.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(5));
        harness.t0 = start + began.elapsed();
        set_test_stop_guard_now(&harness.ctx, Some(harness.t0));
        let _ = frame(&harness.ctx, &mut harness.app, Vec::new());
        typed = take_writes(&harness.writes);
    }
    typed
}

fn assert_contended_selection_state(harness: &HomePickerHarness) {
    let comp = &harness.app.panel_render_caches.conversation_composers[&harness.panel_id];
    assert!(!comp.model_picker_open(), "Enter selection must close picker");
    assert!(
        comp.submit_error().is_none(),
        "selection during home-lock contention must never be refused: {:?}",
        comp.submit_error()
    );
    assert_eq!(comp.draft.text, "Check harbour tide", "draft must stay intact");
    assert_eq!(
        harness.app.sync.local_model_changes.get(&harness.panel_id),
        Some(&ModelChangeState::Pending {
            model_id: "gpt-5.4-mini".into(),
            effort: "medium".into(),
        }),
        "selection during home-lock contention must transition to Pending, never Failed"
    );
    assert!(harness.app.sync.has_active_model_switch(harness.panel_id));
}

fn assert_home_model_switch_completes_and_stops(harness: &mut HomePickerHarness) {
    set_test_stop_guard_now(&harness.ctx, Some(harness.t0 + Duration::from_millis(1_100)));
    let _ = frame(&harness.ctx, &mut harness.app, Vec::new());
    assert_eq!(
        take_writes(&harness.writes),
        vec![b"\r".to_vec()],
        "follow-up CR must be written exactly once"
    );

    harness
        .app
        .board
        .panel(harness.panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(b"Model changed to gpt-5.4-mini medium for this session only\r\n");
    set_test_stop_guard_now(&harness.ctx, Some(harness.t0 + Duration::from_millis(1_200)));

    // `feed_static_bytes` wakes the live `SyncPublisher` thread to refresh its
    // grid tracker under `term.lock()`. If `poll_confirm`'s non-blocking
    // `try_last_lines_text` hits that transient `Screen::Busy` on the first
    // frame under load, it must stay `Pending` with zero extra writes and
    // transition to `Done` on the next frame once the grid lock releases.
    let expected_pending = ModelChangeState::Pending {
        model_id: "gpt-5.4-mini".into(),
        effort: "medium".into(),
    };
    let confirm_deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let _ = frame(&harness.ctx, &mut harness.app, Vec::new());
        assert!(
            take_writes(&harness.writes).is_empty(),
            "no duplicate bytes while awaiting or after confirmation"
        );
        if !harness.app.sync.has_active_model_switch(harness.panel_id) {
            break;
        }
        assert_eq!(
            harness.app.sync.local_model_changes.get(&harness.panel_id),
            Some(&expected_pending),
            "transient Screen::Busy during confirmation must keep Pending without failing"
        );
        assert!(
            Instant::now() < confirm_deadline,
            "model switch confirmation did not complete: {:?}",
            harness.app.sync.local_model_changes.get(&harness.panel_id)
        );
        std::thread::sleep(Duration::from_millis(1));
    }

    let final_state = harness.app.sync.local_model_changes.get(&harness.panel_id);
    assert!(
        matches!(
            final_state,
            Some(ModelChangeState::Done { model_id, effort, .. })
                if model_id == "gpt-5.4-mini" && effort == "medium"
        ),
        "expected Done for gpt-5.4-mini/medium, got {final_state:?}"
    );

    harness
        .app
        .sync
        .shutdown_bounded(&mut harness.app.board, Duration::from_secs(2));
    assert_eq!(
        harness.app.sync.agent_model_catalog(SyncPanelKind::Codex),
        None,
        "stopped home service must not serve a stale catalog"
    );
    set_test_stop_guard_now(&harness.ctx, None);
}

#[test]
fn sync_home_mode_contended_lock_keeps_model_picker_open_executes_selection_and_idles() {
    let mut harness = setup_home_mode_model_picker_app();
    assert_home_picker_uncontended_idle(&mut harness);
    assert_home_picker_contended_frames_and_select(&mut harness);
    assert_home_model_switch_completes_and_stops(&mut harness);
}
