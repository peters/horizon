//! Full-window `HorizonApp` regression tests for the interaction between
//! composer focus height and the anchored model picker popup: same-frame height
//! prediction parity with the picker open, with blocked notices shown, and with
//! the chip text at its maximum length; 1-line and 8-line popup anchoring and
//! panel clamping; zero height flicker across open/close; and zero idle
//! repaints with the picker closed or open.

use std::time::Duration;

use egui::{Key, Modifiers, Rect};
use horizon_core::sync::{SyncAgentEffortOption, SyncAgentModelCatalog, SyncAgentModelOption, SyncPanelKind};
use horizon_core::{MAX_CATALOG_LABEL_CHARS, ModelSwitchRefusal, PanelId, PanelKind};

use super::focus_height::{
    FOCUSED_MIN_HEIGHT, REST_HEIGHT, assert_idle_steps_quiet, assert_list_above_composer,
    assert_list_flush_above_composer, pointer_step, run_idle_step, wait_for_panels_settled,
};
use super::{
    HorizonApp, QUESTION_SINGLE_FIXTURE, VIEWPORT, WORKING_CLAUDE_TRANSCRIPT, add_capturing_panel, app_with_flag,
    find_text_rect, frame, key_press, raw_input, run_app_frame_with_input,
};
use crate::app::attention::AttentionState;
use crate::app::frame_stats::FrameStats;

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
    for vp_focused in [false, true] {
        for _ in 0..2 {
            let _ = run_idle_step(ctx, app, clock, vp_focused);
        }
        app.last_panel_output_at = None;
        app.frame_stats = FrameStats::default();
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
    let popup_8 = assert_picker_panel_cell(
        ctx,
        app,
        clock,
        &PickerCellSpec {
            panel_id: idle_id,
            expected_height: 168.0,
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
    app.last_panel_output_at = None;
    app.frame_stats = FrameStats::default();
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
    let popup_1 = assert_picker_panel_cell(
        ctx,
        app,
        clock,
        &PickerCellSpec {
            panel_id: idle_id,
            expected_height: REST_HEIGHT,
            expected_notice: None,
            expect_flush: true,
            label: "idle wide 1-line longest chip",
        },
    );

    // 2. Close with Esc -> returns focus to composer (3 lines = 63 pt); reopen -> keeps 3 lines.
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
            expected_height: FOCUSED_MIN_HEIGHT,
            expected_notice: None,
            expect_flush: true,
            label: "idle wide 3-line longest chip",
        },
    );
    let _ = frame(ctx, app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    let _ = run_idle_step(ctx, app, clock, false);
    assert!(
        (app.panel_render_caches.conversation_composers[&idle_id].last_rendered_field_height() - FOCUSED_MIN_HEIGHT)
            .abs()
            < 0.5
    );

    verify_idle_eight_line_long_chip(ctx, app, clock, idle_id, popup_1);
}

#[test]
fn focus_height_matrix_with_model_picker_blocked_notice_and_longest_chip_agrees_same_frame_and_idles() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    app.root_viewport_stabilizer = None;
    app.minimap_visible = false;
    app.attention = AttentionState::default();
    app.sync.test_agent_catalogs = vec![long_chip_claude_catalog()];

    let long_idle_transcript = b"\x1b[?2004h\xe2\x9d\xaf /model opus\r\n  \xe2\x8e\xbf  Set model to claude-opus-5-5\r\n\xe2\x9d\xaf /effort deep\r\n  \xe2\x8e\xbf  Set effort level to deep\r\n\xe2\x9d\xaf Check tide\r\n\r\n\xe2\x8f\xba Ready.\r\n\xe2\x9d\xaf \r\n";
    let (idle_id, _) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        long_idle_transcript,
        [20.0, 20.0],
        [680.0, 660.0],
    );
    let (working_id, _) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        WORKING_CLAUDE_TRANSCRIPT,
        [720.0, 20.0],
        [520.0, 660.0],
    );
    wait_for_panels_settled(&ctx, &mut app, &[idle_id, working_id]);

    let mut clock = ctx.input(|i| i.time) + 1.0;
    for _ in 0..3 {
        let _ = run_idle_step(&ctx, &mut app, &mut clock, false);
    }

    verify_idle_long_chip_heights(&ctx, &mut app, &mut clock, idle_id);

    // Working panel: switching focus closes idle panel's picker; opening Working picker shows
    // blocked notice with same-frame parity and zero idle repaints.
    app.focus_panel_and_sync_composer(working_id);
    let _ = run_idle_step(&ctx, &mut app, &mut clock, false);
    assert!(!app.panel_render_caches.conversation_composers[&idle_id].model_picker_open());
    app.panel_render_caches
        .conversation_composers
        .get_mut(&working_id)
        .expect("composer")
        .open_model_picker_for_test();
    let _ = assert_picker_panel_cell(
        &ctx,
        &mut app,
        &mut clock,
        &PickerCellSpec {
            panel_id: working_id,
            expected_height: FOCUSED_MIN_HEIGHT,
            expected_notice: Some(ModelSwitchRefusal::AgentBusy.message()),
            expect_flush: false,
            label: "working panel picker blocked notice",
        },
    );
}

#[test]
fn narrow_question_card_picker_clamps_inside_panel_and_idles() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    app.root_viewport_stabilizer = None;
    app.minimap_visible = false;
    app.attention = AttentionState::default();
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
    let _ = assert_picker_panel_cell(
        &ctx,
        &mut app,
        &mut clock,
        &PickerCellSpec {
            panel_id: question_id,
            expected_height: FOCUSED_MIN_HEIGHT,
            expected_notice: Some(ModelSwitchRefusal::QuestionOpen.message()),
            expect_flush: true,
            label: "narrow question card picker blocked notice",
        },
    );
}
