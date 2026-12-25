//! Deterministic whole-app tests proving that the why strip replaces the Goal
//! row in Conversation view without altering PTY sizing, never showing both in
//! the same frame across local or mirrored arrival, and requesting zero idle
//! repaints.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use egui::{Event, Modifiers, PointerButton, Pos2, Rect, Vec2, ViewportId};
use horizon_conversation::{
    Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node, StartedWith, WHY_ASK_MAX_CHARS,
    derive_why_summary, sanitize_started_with, started_with_place,
};
use horizon_core::agent_work::{AgentBrief, SessionFactsCache, WatchedAgentPoll, WatchedPanelGitTarget, WorkStore};
use horizon_core::sync::{
    SyncDeviceRole, SyncHomeConfig, SyncHomeService, SyncNodeCatalog, SyncPanelKind, SyncPanelRef,
    SyncPanelRegistration, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
};
use horizon_core::{
    CanvasViewState, ConversationPtyWidthMode, Panel, PanelContent, PanelId, PanelKind, PanelView, RuntimeState,
    StartupDecision, Terminal, TerminalSpawnOptions,
};

use super::super::super::HorizonApp;
use super::super::super::bootstrap::configure_fonts;
use super::super::super::sync::BoardViewMode;
use super::super::super::test_support::{
    drawn_texts, end_board_programs, enter_idle_rest, fixture_config, isolate_startup_background_workers, raw_input,
    run_app_frame_with_input, settle_startup_background_work, test_app_with_config_and_startup,
};
use super::super::brief_chrome::GOAL_LINE_HEIGHT;
use super::super::layout::{PanelBodyInsets, PanelFrame};
use crate::conversation_view::why_strip::WHY_STRIP_HEIGHT;
use crate::terminal_widget::pty_resize_audit::PtyResizeAuditGuard;

const VIEWPORT: [f32; 2] = [1280.0, 860.0];
const PANEL_POS: [f32; 2] = [40.0, 40.0];
const PANEL_SIZE: [f32; 2] = [760.0, 660.0];

fn quiet_app(
    why_strip_enabled: bool,
    pty_mode: ConversationPtyWidthMode,
) -> (tempfile::TempDir, egui::Context, HorizonApp) {
    let mut config = fixture_config();
    config.features.conversation_view = true;
    config.features.conversation_why_strip = why_strip_enabled;
    config.features.conversation_pty_width = pty_mode;
    let (temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    ctx.set_fonts(configure_fonts());
    isolate_startup_background_workers(&mut app);
    app.minimap_visible = false;
    app.canvas_view = CanvasViewState::default();
    (temp, ctx, app)
}

fn claude_four_ask_transcript() -> String {
    let prompts = [
        "Inspect the tide-pool buoy parser offsets in src/parser.rs",
        "Add an autumn daylight regression fixture for north pier",
        "Check whether the version two CSV export header needs a bump",
        "Run the full harbour verification suite and report results",
    ];
    let mut out = String::from("\x1b[?2004h");
    for (idx, prompt) in prompts.iter().enumerate() {
        let _ = write!(
            out,
            "\u{276f} {prompt}\r\n\r\n\u{23fa} Finished step {} for tide-pool station telemetry.\r\n\r\n",
            idx + 1
        );
    }
    out.push_str(
        "\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\r\n\
         \u{276f} \r\n\
         \u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\r\n",
    );
    out
}

fn claude_empty_summary_transcript() -> &'static [u8] {
    b"\x1b[?2004h\
      \xe2\x8f\xba Ready to help with the tide-pool project.\r\n\r\n\
      \xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\r\n\
      \xe2\x9d\xaf \r\n\
      \xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\r\n"
}

fn add_agent_panel_with_goal(
    app: &mut HorizonApp,
    replay: &[u8],
    goal: &str,
    size: [f32; 2],
    view: PanelView,
) -> PanelId {
    let ws = app
        .board
        .active_workspace
        .unwrap_or_else(|| app.board.create_workspace("tide-pool"));
    let terminal = Terminal::new_static(40, 120, 2000, false, replay, false);
    let next_id = app.board.panels.iter().map(|p| p.id.0).max().unwrap_or(0) + 1;
    let panel_id = PanelId(next_id);
    let mut panel = Panel::from_content(panel_id, ws, PanelKind::Claude, PanelContent::Terminal(terminal));
    let _ = panel.set_view(view);
    panel.layout.position = PANEL_POS;
    panel.layout.size = size;
    let local_id = panel.local_id.clone();
    app.board.panels.push(panel);
    app.board.workspace_mut(ws).expect("workspace").add_panel(panel_id);
    app.board.focus(panel_id);
    if !goal.is_empty() {
        app.attention.set_brief_for_test(
            &local_id,
            AgentBrief {
                goal: goal.to_owned(),
                now: String::new(),
                result: String::new(),
            },
        );
    }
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

fn goal_row_drawn(output: &egui::FullOutput, goal_text: &str) -> bool {
    let texts = drawn_texts(output);
    let has_label = texts.iter().any(|t| t.text == "Goal");
    let has_goal = texts.iter().any(|t| t.text == goal_text);
    has_label && has_goal
}

fn strip_drawn(output: &egui::FullOutput) -> bool {
    drawn_texts(output).iter().any(|t| t.text == "WHY")
}

#[test]
fn strip_replaces_goal_row_at_top_of_content_rect_and_restores_goal_in_all_fallback_modes() {
    let transcript = claude_four_ask_transcript();
    let goal = "Inspect the tide-pool buoy parser offsets in src/parser.rs";

    // 1. Flag ON with summary: Goal row hidden, strip flush under title bar, list gains 26 pt.
    let (_t1, ctx_on, mut app_on) = quiet_app(true, ConversationPtyWidthMode::Fixed);
    let id_on = add_agent_panel_with_goal(
        &mut app_on,
        transcript.as_bytes(),
        goal,
        PANEL_SIZE,
        PanelView::Conversation,
    );
    let mut clock_on = 1.0;
    settle_startup_background_work(&mut app_on, &[id_on], |app| {
        let _ = step_frame(&ctx_on, app, &mut clock_on, Vec::new());
    });
    let out_on = step_frame(&ctx_on, &mut app_on, &mut clock_on, Vec::new());
    assert!(
        !goal_row_drawn(&out_on, goal),
        "Goal row must not be painted when strip shows"
    );
    assert!(strip_drawn(&out_on), "why strip must be painted");

    let panel_rect = Rect::from_min_size(Pos2::from(PANEL_POS), Vec2::from(PANEL_SIZE));
    let expected_frame = PanelFrame::with_insets(panel_rect, true, PanelBodyInsets::new(GOAL_LINE_HEIGHT, 0.0));
    let view_on = &app_on.panel_render_caches.conversation_views[&id_on];
    let strip_rect = view_on.why_strip().last_strip_rect().expect("strip rect");
    let list_rect_on = view_on.last_scroll_rect();
    assert!(
        (strip_rect.min.y - expected_frame.head.head_rect.max.y).abs() <= 0.5,
        "strip top ({}) must sit flush under title bar bottom ({})",
        strip_rect.min.y,
        expected_frame.head.head_rect.max.y
    );
    assert!(
        (list_rect_on.min.y - (expected_frame.head.head_rect.max.y + WHY_STRIP_HEIGHT)).abs() <= 0.5,
        "list must start directly below the 34 pt strip"
    );

    // 2. Fullscreen panel (body.rs path): Goal row hidden and strip flush at top of content rect.
    app_on.fullscreen_panel = Some(id_on);
    let out_fs = step_frame(&ctx_on, &mut app_on, &mut clock_on, Vec::new());
    assert!(
        !goal_row_drawn(&out_fs, goal),
        "fullscreen Conversation view must hide Goal row when strip shows"
    );
    assert!(
        strip_drawn(&out_fs),
        "fullscreen Conversation view must paint why strip"
    );
    let fs_strip = app_on.panel_render_caches.conversation_views[&id_on]
        .why_strip()
        .last_strip_rect()
        .expect("fullscreen strip rect");
    assert!(
        fs_strip.min.y.abs() <= 0.5,
        "fullscreen strip must start at top of panel content rect (got {})",
        fs_strip.min.y
    );
    app_on.fullscreen_panel = None;

    // 3. Terminal view: Goal row painted, no strip.
    app_on.set_panel_conversation_view(&ctx_on, id_on, PanelView::Terminal);
    let out_term = step_frame(&ctx_on, &mut app_on, &mut clock_on, Vec::new());
    assert!(goal_row_drawn(&out_term, goal), "Terminal view must paint Goal row");
    assert!(!strip_drawn(&out_term), "Terminal view must not paint why strip");

    // 4. Flag OFF: Goal row painted, no strip, list starts below Goal row.
    let (_t2, ctx_off, mut app_off) = quiet_app(false, ConversationPtyWidthMode::Fixed);
    let id_off = add_agent_panel_with_goal(
        &mut app_off,
        transcript.as_bytes(),
        goal,
        PANEL_SIZE,
        PanelView::Conversation,
    );
    let mut clock_off = 1.0;
    settle_startup_background_work(&mut app_off, &[id_off], |app| {
        let _ = step_frame(&ctx_off, app, &mut clock_off, Vec::new());
    });
    let out_off = step_frame(&ctx_off, &mut app_off, &mut clock_off, Vec::new());
    assert!(goal_row_drawn(&out_off, goal), "flag OFF must paint Goal row");
    assert!(!strip_drawn(&out_off), "flag OFF must not paint why strip");
    let list_rect_off = app_off.panel_render_caches.conversation_views[&id_off].last_scroll_rect();
    assert!(
        (list_rect_off.min.y - expected_frame.body.min.y).abs() <= 0.5,
        "flag OFF list top ({}) must match baseline body top ({})",
        list_rect_off.min.y,
        expected_frame.body.min.y
    );

    // 5. Empty summary (no person messages): Goal row painted, no strip.
    let (_t3, ctx_empty, mut app_empty) = quiet_app(true, ConversationPtyWidthMode::Fixed);
    let id_empty = add_agent_panel_with_goal(
        &mut app_empty,
        claude_empty_summary_transcript(),
        goal,
        PANEL_SIZE,
        PanelView::Conversation,
    );
    let mut clock_empty = 1.0;
    settle_startup_background_work(&mut app_empty, &[id_empty], |app| {
        let _ = step_frame(&ctx_empty, app, &mut clock_empty, Vec::new());
    });
    let out_empty = step_frame(&ctx_empty, &mut app_empty, &mut clock_empty, Vec::new());
    assert!(goal_row_drawn(&out_empty, goal), "empty summary must paint Goal row");
    assert!(!strip_drawn(&out_empty), "empty summary must not paint why strip");

    end_board_programs(&mut app_on);
    end_board_programs(&mut app_off);
    end_board_programs(&mut app_empty);
}

fn panel_pty_dims(app: &HorizonApp, panel_id: PanelId) -> (u16, u16) {
    let term = app.board.panel(panel_id).and_then(Panel::terminal).expect("terminal");
    (term.rows(), term.cols())
}

fn assert_pty_unchanged(
    audit: &PtyResizeAuditGuard,
    app: &HorizonApp,
    panel_id: PanelId,
    expected: (u16, u16),
    context: &str,
) {
    assert_eq!(panel_pty_dims(app, panel_id), expected, "{context}: PTY size shifted");
    assert!(
        audit
            .take_messages_for(app.board.panel(panel_id).expect("panel"))
            .is_empty(),
        "{context}: expected 0 PTY resizes"
    );
}

#[test]
fn local_first_summary_arrival_never_shows_both_or_neither_and_keeps_pty_size_unchanged() {
    let goal = "Inspect the tide-pool buoy parser offsets in src/parser.rs";
    let transcript = claude_four_ask_transcript();

    for pty_mode in [ConversationPtyWidthMode::FollowPanel, ConversationPtyWidthMode::Fixed] {
        let audit = PtyResizeAuditGuard::start();
        let (_temp, ctx, mut app) = quiet_app(true, pty_mode);
        let panel_id = add_agent_panel_with_goal(
            &mut app,
            claude_empty_summary_transcript(),
            goal,
            PANEL_SIZE,
            PanelView::Conversation,
        );
        let mut clock = 1.0;
        settle_startup_background_work(&mut app, &[panel_id], |app| {
            let _ = step_frame(&ctx, app, &mut clock, Vec::new());
        });

        let out_before = step_frame(&ctx, &mut app, &mut clock, Vec::new());
        assert!(goal_row_drawn(&out_before, goal), "mode={pty_mode:?}: Goal row before");
        assert!(!strip_drawn(&out_before), "mode={pty_mode:?}: no strip before");

        let dims_before = panel_pty_dims(&app, panel_id);
        audit.track_panel(app.board.panel(panel_id).expect("panel"));
        app.board
            .panel(panel_id)
            .and_then(Panel::terminal)
            .expect("terminal")
            .feed_static_bytes(transcript.as_bytes());

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut saw_strip = false;
        while Instant::now() < deadline {
            let out = step_frame(&ctx, &mut app, &mut clock, Vec::new());
            let has_goal = goal_row_drawn(&out, goal);
            let has_strip = strip_drawn(&out);
            assert!(
                has_goal ^ has_strip,
                "mode={pty_mode:?}: transition frame must show exactly one of Goal ({has_goal}) or strip ({has_strip})"
            );
            assert_pty_unchanged(&audit, &app, panel_id, dims_before, "summary arrival");
            if has_strip {
                saw_strip = true;
                break;
            }
            std::thread::yield_now();
        }
        assert!(saw_strip, "mode={pty_mode:?}: strip never arrived");

        app.set_panel_conversation_view(&ctx, panel_id, PanelView::Terminal);
        let out_term = step_frame(&ctx, &mut app, &mut clock, Vec::new());
        assert!(goal_row_drawn(&out_term, goal) && !strip_drawn(&out_term));
        assert_pty_unchanged(&audit, &app, panel_id, dims_before, "switch to Terminal");

        app.set_panel_conversation_view(&ctx, panel_id, PanelView::Conversation);
        let out_back = step_frame(&ctx, &mut app, &mut clock, Vec::new());
        assert!(!goal_row_drawn(&out_back, goal) && strip_drawn(&out_back));
        assert_pty_unchanged(&audit, &app, panel_id, dims_before, "switch back to Conversation");

        end_board_programs(&mut app);
    }
}

struct MirroredGoalFixture {
    _temp: tempfile::TempDir,
    ctx: egui::Context,
    app: HorizonApp,
    home: SyncHomeService,
    src_term: Terminal,
    mirror_id: PanelId,
}

fn start_mirrored_goal_fixture(goal: &str) -> MirroredGoalFixture {
    let (temp, ctx, mut app) = quiet_app(true, ConversationPtyWidthMode::Fixed);
    let home_dir = temp.path().join("home-goal");
    std::fs::create_dir_all(&home_dir).expect("create sync home dir");
    let mut home_cfg = SyncHomeConfig::new(home_dir, "home-goal", "Home")
        .with_port(0)
        .with_tailnet_ips(Vec::new());
    home_cfg.enable_conversation_sync = true;
    (home_cfg.poll_interval, home_cfg.reconnect_min) = (Duration::from_millis(15), Duration::from_millis(40));
    let home = SyncHomeService::start(home_cfg).expect("start loopback home");

    let src_term = Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), "stty -echo raw; exec cat".into()],
        cwd: Some(temp.path().to_path_buf()),
        rows: 40,
        cols: 120,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 2000,
        window_id: 1,
        replay_bytes: claude_empty_summary_transcript().to_vec(),
        env: std::collections::HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn live cat terminal");
    let ws = SyncWorkspaceSummary {
        workspace_id: "ws-1".into(),
        name: "Tide Pool".into(),
        cwd: "/home/demo".into(),
        ..Default::default()
    };
    let mut reg = SyncPanelRegistration::new(
        "p-mirror-1",
        "ws-1",
        "Buoy Parser",
        SyncPanelKind::Claude,
        Some(src_term.sync_handle()),
    );
    reg.summary.brief_goal = goal.into();
    (reg.summary.position_x, reg.summary.position_y) = (PANEL_POS[0], PANEL_POS[1]);
    (reg.summary.width, reg.summary.height) = (PANEL_SIZE[0], PANEL_SIZE[1]);
    home.set_catalog(SyncNodeCatalog {
        workspaces: vec![ws],
        panels: vec![reg],
        ..Default::default()
    });

    let code = home.create_code(SyncDeviceRole::Full).expect("pairing code");
    let mut sub_cfg = SyncSubscriberConfig::new(
        &home.loopback_ws_url(),
        SyncSubscriberAuth::pairing_code(code.code()),
        temp.path().join("away-goal.db"),
        "dev-away-goal",
        "Away",
        SyncDeviceRole::Full,
    );
    sub_cfg.enable_conversation_sync = true;
    (sub_cfg.poll_interval, sub_cfg.reconnect_min) = (Duration::from_millis(15), Duration::from_millis(40));
    let sub = SyncSubscriber::start(sub_cfg).expect("start away subscriber");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !sub.hub_supports_conversation() || sub.board_summary().is_none_or(|s| s.panels.is_empty()) {
        assert!(Instant::now() < deadline, "timed out waiting for synced catalog");
        std::thread::yield_now();
    }
    app.sync.set_test_subscriber(sub);

    let sum = app.sync.subscriber().expect("sub").board_summary().expect("summary");
    let wake = app.output_wake.clone();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    app.sync
        .subscriber()
        .expect("sub")
        .set_conversation_subscriptions(vec![SyncPanelRef {
            node_id: "home-goal".into(),
            panel_id: "p-mirror-1".into(),
        }]);
    let (mirror_id, mirror_ws) = app
        .board
        .panels
        .iter()
        .find(|p| p.kind == PanelKind::Claude)
        .map(|p| (p.id, p.workspace_id))
        .expect("mirrored claude panel");
    app.switch_board_view_mode(&ctx, BoardViewMode::RemoteNode("home-goal".into()));
    app.board.focus_workspace(mirror_ws);
    app.board.focus(mirror_id);
    if let Some(panel) = app.board.panel_mut(mirror_id) {
        panel.layout.position = PANEL_POS;
        panel.layout.size = PANEL_SIZE;
    }
    app.canvas_view = CanvasViewState::default();
    MirroredGoalFixture {
        _temp: temp,
        ctx,
        app,
        home,
        src_term,
        mirror_id,
    }
}

fn step_panels_only(ctx: &egui::Context, app: &mut HorizonApp, clock: &mut f64) -> egui::FullOutput {
    *clock += 0.25;
    let mut raw = raw_input(VIEWPORT, None);
    raw.time = Some(*clock);
    let mut out = ctx.run_ui(raw, |ui| {
        app.render_panels(ui.ctx());
    });
    out.textures_delta.clear();
    out
}

#[test]
fn mirrored_panel_first_summary_arrival_never_shows_both_or_neither() {
    let goal = "Inspect the tide-pool buoy parser offsets in src/parser.rs";
    let mut fx = start_mirrored_goal_fixture(goal);
    let mirrored_brief_goal = fx
        .app
        .board
        .panel(fx.mirror_id)
        .and_then(|panel| fx.app.panel_brief(panel))
        .map(|b| b.goal.clone());
    assert_eq!(mirrored_brief_goal.as_deref(), Some(goal));

    let mut clock = 1.0;
    // Frame 1 sizes the new egui Area; frame 2 paints the mirrored panel.
    let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut clock);
    let out_initial = step_panels_only(&fx.ctx, &mut fx.app, &mut clock);
    assert!(
        goal_row_drawn(&out_initial, goal),
        "mirrored panel must show Goal row before first summary"
    );
    assert!(
        !strip_drawn(&out_initial),
        "mirrored panel must not show strip before first summary"
    );

    fx.src_term.write_input(claude_four_ask_transcript().as_bytes());
    fx.home.notify_output();
    let arrival_deadline = Instant::now() + Duration::from_secs(10);
    let mut saw_strip = false;
    while Instant::now() < arrival_deadline {
        let out = step_panels_only(&fx.ctx, &mut fx.app, &mut clock);
        let has_goal = goal_row_drawn(&out, goal);
        let has_strip = strip_drawn(&out);
        assert!(
            has_goal ^ has_strip,
            "mirrored transition frame must show exactly one of Goal row ({has_goal}) or strip ({has_strip})"
        );
        if has_strip {
            saw_strip = true;
            break;
        }
        std::thread::yield_now();
    }
    assert!(saw_strip, "mirrored why strip never arrived");

    // A focused composer blinks its caret with a timed repaint. The composer
    // holds the focus only when the mirrored document arrives before the first
    // frame; otherwise the terminal holds it. Release the composer focus so the
    // steady frames are the same in both orders.
    // When the first conversation frame has the strip, that frame gives the keys
    // of the terminal to the composer. The next frame ends this move: a release
    // before it only gives the focus back to the composer.
    let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut clock);
    fx.app
        .panel_render_caches
        .conversation_composers
        .get_mut(&fx.mirror_id)
        .expect("mirrored composer")
        .release_focus(&fx.ctx);
    let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut clock);
    let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut clock);

    // Steady mirrored frames stay idle with zero rebuilds and zero repaint requests.
    let strip_builds = fx.app.panel_render_caches.conversation_views[&fx.mirror_id]
        .why_strip()
        .strip_layout_rebuilds();
    for step in 0..10 {
        let out = step_panels_only(&fx.ctx, &mut fx.app, &mut clock);
        assert!(
            !goal_row_drawn(&out, goal),
            "steady mirrored frame {step} must keep Goal hidden"
        );
        assert!(
            strip_drawn(&out),
            "steady mirrored frame {step} must keep strip visible"
        );
        let delay = out
            .viewport_output
            .get(&ViewportId::ROOT)
            .map_or(Duration::MAX, |vp| vp.repaint_delay);
        assert!(
            delay >= Duration::from_millis(900),
            "steady mirrored frame {step} requested repaint (delay={delay:?}, causes={:?})",
            fx.ctx.repaint_causes()
        );
    }
    assert_eq!(
        fx.app.panel_render_caches.conversation_views[&fx.mirror_id]
            .why_strip()
            .strip_layout_rebuilds(),
        strip_builds
    );

    fx.app.sync.shutdown_bounded(&mut fx.app.board, Duration::from_secs(2));
    fx.home.stop(Duration::from_secs(2));
    let _ = fx.src_term.shutdown_with_timeout(Duration::from_secs(2));
    end_board_programs(&mut fx.app);
}

#[test]
fn idle_frames_with_goal_and_summary_do_zero_layouts_and_zero_repaints_closed_and_open() {
    let transcript = claude_four_ask_transcript();
    let goal = "Inspect the tide-pool buoy parser offsets in src/parser.rs";
    let (_temp, ctx, mut app) = quiet_app(true, ConversationPtyWidthMode::Fixed);
    let panel_id = add_agent_panel_with_goal(
        &mut app,
        transcript.as_bytes(),
        goal,
        PANEL_SIZE,
        PanelView::Conversation,
    );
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

    let assert_quiet_20 = |ctx: &egui::Context, app: &mut HorizonApp, clock: &mut f64, label: &str| {
        // The frames before this point ran in real time, so the FPS meter still owes one refresh.
        enter_idle_rest(app);
        let strip_builds = app.panel_render_caches.conversation_views[&panel_id]
            .why_strip()
            .strip_layout_rebuilds();
        let sheet_builds = app.panel_render_caches.conversation_views[&panel_id]
            .why_strip()
            .sheet_layout_rebuilds();
        let fp_builds = app.panel_render_caches.conversation_views[&panel_id]
            .why_strip()
            .started_with_fingerprint_recomputations();
        for step in 0..20 {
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
        let why = app.panel_render_caches.conversation_views[&panel_id].why_strip();
        assert_eq!(
            why.strip_layout_rebuilds(),
            strip_builds,
            "{label}: strip rebuilt while idle"
        );
        assert_eq!(
            why.sheet_layout_rebuilds(),
            sheet_builds,
            "{label}: sheet rebuilt while idle"
        );
        assert_eq!(
            why.started_with_fingerprint_recomputations(),
            fp_builds,
            "{label}: fingerprint recomputed while idle"
        );
    };

    assert_quiet_20(&ctx, &mut app, &mut clock, "closed strip with goal");

    let strip_center = app.panel_render_caches.conversation_views[&panel_id]
        .why_strip()
        .last_strip_screen_rect()
        .expect("strip screen rect")
        .center();
    let _ = click_pos(&ctx, &mut app, &mut clock, strip_center);
    assert!(
        app.panel_render_caches.conversation_views[&panel_id]
            .why_strip()
            .is_open()
    );
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
    let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());

    let sw = app.panel_render_caches.conversation_views[&panel_id]
        .why_strip()
        .last_started_with_sheet();
    assert!(sw.visible, "open sheet must show STARTED WITH for 4-ask session");
    assert!(sw.link_block.is_some(), "4-ask session must link to the first message");

    assert_quiet_20(&ctx, &mut app, &mut clock, "open sheet with started-with section");

    end_board_programs(&mut app);
}

#[test]
fn brief_and_ask_sanitiser_outputs_match_across_line_breaks_bounds_and_bidi_chars() {
    let extract_goal = |raw: &str, session_id: &str| -> String {
        let temp = tempfile::tempdir().expect("tempdir");
        let proj = temp.path().join(".claude/projects/-home-demo");
        std::fs::create_dir_all(&proj).expect("mkdir");
        let line = serde_json::json!({
            "type": "user",
            "message": { "role": "user", "content": raw },
        })
        .to_string();
        std::fs::write(proj.join(format!("{session_id}.jsonl")), format!("{line}\n")).expect("write transcript");
        let store = WorkStore::new(&temp.path().join(".horizon/work"));
        let target = WatchedPanelGitTarget {
            local_id: "p-brief".into(),
            kind: PanelKind::Claude,
            cwd: Some(std::path::PathBuf::from("/home/demo")),
            session_id: Some(session_id.into()),
            work_owner_token: None,
        };
        let mut cache = SessionFactsCache::default();
        let resolved = cache.resolve_with_briefs(&store, Some(temp.path()), &[target], &WatchedAgentPoll::default());
        resolved.briefs.get("p-brief").expect("extracted brief").goal.clone()
    };

    let make_doc = |first: &str| {
        let doc = ConversationDocument {
            has_conversation_form: true,
            blocks: vec![
                Block {
                    id: BlockId::new(10),
                    body: BlockBody::Person(vec![Node::Paragraph(vec![Inline {
                        text: first.to_owned(),
                        style: InlineStyle::NONE,
                        link: None,
                    }])]),
                },
                Block {
                    id: BlockId::new(20),
                    body: BlockBody::Person(vec![Node::Paragraph(vec![Inline {
                        text: "Run final verification checks".to_owned(),
                        style: InlineStyle::NONE,
                        link: None,
                    }])]),
                },
            ],
            revision: 1,
            ..ConversationDocument::default()
        };
        derive_why_summary(&doc, false)
    };

    // Case 1: line break.
    let raw_lb = "Inspect the tide-pool\nsensor 02\n\noffset";
    let goal_lb = extract_goal(raw_lb, "11111111-1111-4111-8111-111111111111");
    let summary_lb = make_doc(raw_lb);
    assert_eq!(goal_lb, "Inspect the tide-pool sensor 02 offset");
    assert_eq!(summary_lb.asks[1].text, "Inspect the tide-pool sensor 02 offset");
    assert_eq!(started_with_place(&summary_lb, &goal_lb), StartedWith::Ask(1));

    // Case 2: long message above both bounds (> 600 chars).
    let raw_long = "Inspect the tide-pool buoy calibration table across every harbour station ".repeat(12);
    let goal_long = extract_goal(&raw_long, "22222222-2222-4222-8222-222222222222");
    let summary_long = make_doc(&raw_long);
    assert!(goal_long.ends_with('\u{2026}'));
    assert!(summary_long.asks[1].text.ends_with('\u{2026}'));
    assert!(summary_long.asks[1].text.chars().count() <= WHY_ASK_MAX_CHARS);
    assert_eq!(started_with_place(&summary_long, &goal_long), StartedWith::Ask(1));

    // Case 3: control char and bidi override char.
    let raw_bidi = "Inspect the tide-pool \x07\u{202E}buoy parser";
    let goal_bidi = extract_goal(raw_bidi, "33333333-3333-4333-8333-333333333333");
    let summary_bidi = make_doc("Inspect the tide-pool \u{202E}buoy parser");
    assert!(goal_bidi.contains('\u{202E}'), "brief sanitiser leaves bidi chars raw");
    assert!(!goal_bidi.contains('\x07'), "brief sanitiser strips C0 control chars");
    assert!(
        !summary_bidi.asks[1].text.contains('\u{202E}'),
        "ask sanitiser escapes bidi chars"
    );
    assert_eq!(started_with_place(&summary_bidi, &goal_bidi), StartedWith::Ask(1));
    assert_eq!(
        started_with_place(&summary_bidi, &sanitize_started_with(&goal_bidi)),
        StartedWith::Ask(1)
    );
    assert!(!sanitize_started_with(&goal_bidi).contains('\u{202E}'));
}
