//! Scroll-input matrix (local/mirrored x idle/streaming x 4 inputs) and top-of-history indicator tests.

mod compact;
mod divider;
mod find;
mod held_thumb;
mod home_to_top;

use std::time::{Duration, Instant};

use egui::epaint::{Shape, TextShape};
use egui::{Event, FullOutput, Key, Modifiers, MouseWheelUnit, PointerButton, Pos2, TouchPhase, Vec2, ViewportId};
use horizon_core::sync::{
    SyncDeviceRole, SyncHomeConfig, SyncHomeService, SyncNodeCatalog, SyncPanelKind, SyncPanelRef,
    SyncPanelRegistration, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
};
use horizon_core::{
    CanvasViewState, ConversationPtyWidthMode, PanelId, PanelKind, RuntimeState, StartupDecision, Terminal,
};

use super::super::HorizonApp;
use super::super::bootstrap::configure_fonts;
use super::super::sync::BoardViewMode;
use super::super::test_support::{
    fixture_config, isolate_startup_background_workers, raw_input, test_app_with_config_and_startup,
};
use super::conversation_paging_tests::{
    VIEWPORT, build_synthetic_claude_history, scroll_to_top_and_wait_for_all_pages, settle_paged_app, setup_paged_app,
};

#[derive(Clone, Copy, Debug)]
enum ScrollInputKind {
    ScrollbarDrag,
    MouseWheel,
    HomeKey,
    PageUp,
}

mod restart;

const ALL_INPUTS: [ScrollInputKind; 4] = [
    ScrollInputKind::ScrollbarDrag,
    ScrollInputKind::MouseWheel,
    ScrollInputKind::HomeKey,
    ScrollInputKind::PageUp,
];

fn make_stream_chunk(idx: usize) -> Vec<u8> {
    format!("\r\n\u{23fa} Streaming update {idx:04}: buoy telemetry packet received.\r\n  Channel X-{idx:04}: ok.\r\n")
        .into_bytes()
}

/// The window of a test. A test can store another size than [`VIEWPORT`].
fn window_size(ctx: &egui::Context) -> [f32; 2] {
    ctx.data(|data| data.get_temp(egui::Id::NULL)).unwrap_or(VIEWPORT)
}

fn step_panels_only(ctx: &egui::Context, app: &mut HorizonApp, clock: &mut f64, events: Vec<Event>) -> FullOutput {
    *clock += 1.0 / 60.0;
    let mut input = raw_input(window_size(ctx), None);
    input.time = Some(*clock);
    input.events = events;
    let mut out = ctx.run_ui(input, |ui| {
        app.render_panels(ui.ctx());
    });
    out.textures_delta.clear();
    out
}

fn collect_output_texts(output: &FullOutput) -> Vec<String> {
    text_shapes(output)
        .into_iter()
        .map(|t| t.galley.text().to_owned())
        .collect()
}

fn text_shapes(output: &FullOutput) -> Vec<&TextShape> {
    fn collect<'a>(shape: &'a Shape, out: &mut Vec<&'a TextShape>) {
        match shape {
            Shape::Text(text) => out.push(text),
            Shape::Vec(children) => {
                for child in children {
                    collect(child, out);
                }
            }
            _ => {}
        }
    }

    let mut texts = Vec::new();
    for clipped in &output.shapes {
        collect(&clipped.shape, &mut texts);
    }
    texts
}

fn drag_scrollbar_to_top(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    clock: &mut f64,
    bar_x: f32,
    thumb_bottom: Pos2,
    thumb_top: Pos2,
    on_tick: &mut impl FnMut(&mut HorizonApp, usize),
) {
    for _ in 0..4 {
        let _ = step_panels_only(ctx, app, clock, vec![Event::PointerMoved(thumb_bottom)]);
    }
    on_tick(app, 0);
    let _ = step_panels_only(
        ctx,
        app,
        clock,
        vec![
            Event::PointerMoved(thumb_bottom),
            Event::PointerButton {
                pos: thumb_bottom,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    on_tick(app, 1);
    for step in 1..=12 {
        #[allow(clippy::cast_precision_loss)]
        let t = step as f32 / 12.0;
        let y = thumb_bottom.y + (thumb_top.y - thumb_bottom.y) * t;
        let _ = step_panels_only(ctx, app, clock, vec![Event::PointerMoved(Pos2::new(bar_x, y))]);
        on_tick(app, step + 1);
    }
    let _ = step_panels_only(
        ctx,
        app,
        clock,
        vec![
            Event::PointerMoved(thumb_top),
            Event::PointerButton {
                pos: thumb_top,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    on_tick(app, 14);
}

fn wheel_or_key_to_top(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    panel_id: PanelId,
    clock: &mut f64,
    kind: ScrollInputKind,
    center: Pos2,
    on_tick: &mut impl FnMut(&mut HorizonApp, usize),
) {
    match kind {
        ScrollInputKind::MouseWheel => {
            for _ in 0..3 {
                let _ = step_panels_only(ctx, app, clock, vec![Event::PointerMoved(center)]);
            }
            for step in 0..80 {
                let _ = step_panels_only(
                    ctx,
                    app,
                    clock,
                    vec![
                        Event::PointerMoved(center),
                        Event::MouseWheel {
                            source: egui::MouseWheelSource::Trackpad,
                            unit: MouseWheelUnit::Point,
                            delta: Vec2::new(0.0, 2000.0),
                            phase: TouchPhase::Move,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                );
                on_tick(app, step);
                let v = app.panel_render_caches.conversation_views.get(&panel_id).expect("view");
                if v.scroll_offset_y() <= v.top_reserve_height() + 10.0 && step >= 3 {
                    break;
                }
            }
        }
        ScrollInputKind::HomeKey => {
            let _ = step_panels_only(
                ctx,
                app,
                clock,
                vec![Event::Key {
                    key: Key::Home,
                    physical_key: Some(Key::Home),
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::CTRL,
                }],
            );
            on_tick(app, 0);
            for step in 1..=25 {
                let _ = step_panels_only(ctx, app, clock, Vec::new());
                on_tick(app, step);
            }
        }
        ScrollInputKind::PageUp => {
            for step in 0..120 {
                let _ = step_panels_only(
                    ctx,
                    app,
                    clock,
                    vec![Event::Key {
                        key: Key::PageUp,
                        physical_key: Some(Key::PageUp),
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    }],
                );
                on_tick(app, step);
                let v = app.panel_render_caches.conversation_views.get(&panel_id).expect("view");
                if v.scroll_offset_y() <= v.top_reserve_height() + 10.0 && step >= 3 {
                    break;
                }
            }
        }
        ScrollInputKind::ScrollbarDrag => {}
    }
}

fn drive_input_to_top(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    panel_id: PanelId,
    clock: &mut f64,
    kind: ScrollInputKind,
    mut on_tick: impl FnMut(&mut HorizonApp, usize),
) {
    let (scroll_rect, scroll_id) = {
        let v = app.panel_render_caches.conversation_views.get(&panel_id).expect("view");
        (
            v.last_scroll_rect(),
            v.last_scroll_area_id_for_test().expect("scroll_id"),
        )
    };
    let vbar_rect = ctx.read_response(scroll_id.with(1usize)).map_or_else(
        || egui::Rect::from_min_max(Pos2::new(scroll_rect.max.x - 10.0, scroll_rect.min.y), scroll_rect.max),
        |r| r.rect,
    );
    if matches!(kind, ScrollInputKind::ScrollbarDrag) {
        let bar_x = vbar_rect.center().x;
        let thumb_bottom = Pos2::new(bar_x, vbar_rect.max.y - 6.0);
        let thumb_top = Pos2::new(bar_x, vbar_rect.min.y + 4.0);
        drag_scrollbar_to_top(ctx, app, clock, bar_x, thumb_bottom, thumb_top, &mut on_tick);
    } else {
        wheel_or_key_to_top(ctx, app, panel_id, clock, kind, scroll_rect.center(), &mut on_tick);
    }
}

fn assert_steady_zero_repaints(ctx: &egui::Context, app: &mut HorizonApp, clock: &mut f64, label: &str) {
    for _ in 0..10 {
        *clock += 0.1;
        let _ = step_panels_only(ctx, app, clock, Vec::new());
    }
    let steady = step_panels_only(ctx, app, clock, Vec::new());
    let delay = steady
        .viewport_output
        .get(&ViewportId::ROOT)
        .map_or(Duration::MAX, |vp| vp.repaint_delay);
    assert!(
        delay > Duration::ZERO,
        "{label}: steady frame after loading must request zero repaints (delay={delay:?})"
    );
}

fn verify_local_scroll_case(streaming: bool, input_kind: ScrollInputKind) {
    let (_temp, ctx, mut app, panel_id) = setup_paged_app(600, 120);
    app.sidebar_visible = false;
    if let Some(p) = app.board.panel_mut(panel_id) {
        p.layout.position = [40.0, 20.0];
        p.layout.size = [820.0, 620.0];
    }
    let mut clock = 1.0_f64;
    settle_paged_app(&ctx, &mut app, panel_id, &mut clock);
    app.canvas_view = CanvasViewState::default();
    for _ in 0..3 {
        let _ = step_panels_only(&ctx, &mut app, &mut clock, Vec::new());
    }

    let init_first_block = app
        .board
        .panel(panel_id)
        .expect("panel")
        .conversation()
        .current()
        .expect("doc")
        .blocks
        .first()
        .expect("first")
        .id
        .line();

    let mut stream_idx = 0usize;
    drive_input_to_top(&ctx, &mut app, panel_id, &mut clock, input_kind, |app, step| {
        if streaming
            && step % 2 == 0
            && let Some(term) = app.board.panel_mut(panel_id).and_then(|p| p.terminal_mut())
        {
            stream_idx += 1;
            term.feed_static_bytes(&make_stream_chunk(stream_idx));
        }
    });

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if streaming
            && stream_idx < 20
            && let Some(term) = app.board.panel_mut(panel_id).and_then(|p| p.terminal_mut())
        {
            stream_idx += 1;
            term.feed_static_bytes(&make_stream_chunk(stream_idx));
        }
        let _ = step_panels_only(&ctx, &mut app, &mut clock, Vec::new());
        let loaded = app
            .board
            .panel(panel_id)
            .expect("panel")
            .conversation()
            .history_view()
            .and_then(|h| h.document.blocks.first().map(|b| b.id.line()));
        let in_flight = app
            .board
            .panel(panel_id)
            .expect("panel")
            .conversation()
            .is_page_job_in_flight();
        // Home goes on to the first message.
        let is_moving = app.panel_render_caches.conversation_views[&panel_id].is_scroll_animating();
        if loaded.is_some_and(|line| line < init_first_block) && !in_flight && !is_moving {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "LOCAL streaming={streaming} input={input_kind:?}: timed out loading older page"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    let final_first = app
        .board
        .panel(panel_id)
        .expect("panel")
        .conversation()
        .history_view()
        .expect("history_view")
        .document
        .blocks
        .first()
        .expect("first")
        .id
        .line();
    let v = app.panel_render_caches.conversation_views.get(&panel_id).expect("view");
    assert!(
        final_first < init_first_block,
        "LOCAL streaming={streaming} input={input_kind:?}: older blocks must prepend ({final_first} < {init_first_block})"
    );
    assert!(
        !v.is_following_tail() && v.last_jump_to_live_rect().is_some(),
        "LOCAL streaming={streaming} input={input_kind:?}: must stay off tail with Jump to live shown"
    );
    if !streaming {
        assert_steady_zero_repaints(&ctx, &mut app, &mut clock, &format!("LOCAL input={input_kind:?}"));
    }
}

struct AwayMirrorFixture {
    temp: tempfile::TempDir,
    home: SyncHomeService,
    src_term: Terminal,
    ctx: egui::Context,
    app: HorizonApp,
    mirror_id: PanelId,
    clock: f64,
}

/// Turns of the synthetic transcript of the home panel.
const TURNS: usize = 600;

/// A restart must bind the same address. Other tests can briefly use the released
/// loopback port while the away view observes the disconnect.
fn start_paging_home(config: &SyncHomeConfig) -> SyncHomeService {
    use std::error::Error as _;
    use std::io;

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let error = match SyncHomeService::start(config.clone()) {
            Ok(home) => return home,
            Err(error) => error,
        };
        let port_busy = error
            .source()
            .and_then(|source| source.downcast_ref::<io::Error>())
            .is_some_and(|err| err.kind() == io::ErrorKind::AddrInUse);
        assert!(
            config.port != 0 && port_busy && Instant::now() < deadline,
            "start home failed {error:?}"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn start_home_service_with_claude_panel(
    temp: &tempfile::TempDir,
    port: u16,
    replay_bytes: Vec<u8>,
) -> (SyncHomeService, Terminal) {
    let home_dir = temp.path().join("home-paging");
    std::fs::create_dir_all(&home_dir).expect("home dir");
    let mut home_cfg = SyncHomeConfig::new(home_dir, "home-paging", "Home")
        .with_port(port)
        .with_tailnet_ips(Vec::new());
    home_cfg.enable_conversation_sync = true;
    (home_cfg.poll_interval, home_cfg.reconnect_min) = (Duration::from_millis(15), Duration::from_millis(40));
    let home = start_paging_home(&home_cfg);

    let src_term = restart::spawn_paging_terminal(temp, replay_bytes);
    let ws = SyncWorkspaceSummary {
        workspace_id: "ws-1".into(),
        name: "tide-pool".into(),
        cwd: "/home/demo".into(),
        ..Default::default()
    };
    let mut reg = SyncPanelRegistration::new(
        "p-mirror-1",
        "ws-1",
        "Claude Code",
        SyncPanelKind::Claude,
        Some(src_term.sync_handle()),
    );
    (reg.summary.position_x, reg.summary.position_y) = (40.0, 20.0);
    (reg.summary.width, reg.summary.height) = (820.0, 620.0);
    home.set_catalog(SyncNodeCatalog {
        workspaces: vec![ws],
        panels: vec![reg],
        ..Default::default()
    });
    (home, src_term)
}

fn setup_away_mirrored_app() -> AwayMirrorFixture {
    setup_away_with_replay(build_synthetic_claude_history("harbour", 1, TURNS))
}

fn setup_away_with_replay(replay_bytes: Vec<u8>) -> AwayMirrorFixture {
    setup_away_via(replay_bytes, SyncHomeService::loopback_ws_url)
}

fn setup_away_via(replay_bytes: Vec<u8>, endpoint: impl FnOnce(&SyncHomeService) -> String) -> AwayMirrorFixture {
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
    app.sidebar_visible = false;
    let (home, src_term) = start_home_service_with_claude_panel(&temp, 0, replay_bytes);

    let code = home.create_code(SyncDeviceRole::Full).expect("code");
    let mut sub_cfg = SyncSubscriberConfig::new(
        &endpoint(&home),
        SyncSubscriberAuth::pairing_code(code.code()),
        temp.path().join("away-paging.db"),
        "dev-away-paging",
        "Away",
        SyncDeviceRole::Full,
    );
    sub_cfg.enable_conversation_sync = true;
    (sub_cfg.poll_interval, sub_cfg.reconnect_min) = (Duration::from_millis(15), Duration::from_millis(40));
    let sub = SyncSubscriber::start(sub_cfg).expect("start sub");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !sub.hub_supports_conversation_history() || sub.board_summary().is_none_or(|s| s.panels.is_empty()) {
        assert!(Instant::now() < deadline, "wait catalog and conversation-history-v1");
        std::thread::sleep(Duration::from_millis(10));
    }
    app.sync.set_test_subscriber(sub);
    let sum = app.sync.subscriber().expect("sub").board_summary().expect("sum");
    let wake = app.output_wake.clone();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    // Without a summary the composer takes the home as offline.
    app.sync.set_cached_summary_for_test(sum);
    app.sync
        .subscriber()
        .expect("sub")
        .set_conversation_subscriptions(vec![SyncPanelRef {
            node_id: "home-paging".into(),
            panel_id: "p-mirror-1".into(),
        }]);
    let (mirror_id, mirror_ws) = app
        .board
        .panels
        .iter()
        .find(|p| p.kind == PanelKind::Claude)
        .map(|p| (p.id, p.workspace_id))
        .expect("mirror panel");
    app.switch_board_view_mode(&ctx, BoardViewMode::RemoteNode("home-paging".into()));
    app.board.focus_workspace(mirror_ws);
    app.board.focus(mirror_id);
    if let Some(panel) = app.board.panel_mut(mirror_id) {
        panel.layout.position = [40.0, 20.0];
        panel.layout.size = [820.0, 620.0];
    }
    app.canvas_view = CanvasViewState::default();

    let mut clock = 1.0_f64;
    while !app
        .sync
        .subscriber()
        .expect("sub")
        .remote_conversation("home-paging", "p-mirror-1")
        .is_some_and(|s| matches!(s.status, horizon_core::sync::RemoteConversationStatus::Document(_)))
    {
        assert!(Instant::now() < deadline, "wait remote doc");
        let _ = step_panels_only(&ctx, &mut app, &mut clock, Vec::new());
        std::thread::sleep(Duration::from_millis(15));
    }
    for _ in 0..5 {
        let _ = step_panels_only(&ctx, &mut app, &mut clock, Vec::new());
    }
    AwayMirrorFixture {
        temp,
        home,
        src_term,
        ctx,
        app,
        mirror_id,
        clock,
    }
}

fn verify_away_scroll_case(streaming: bool, input_kind: ScrollInputKind) {
    let mut fx = setup_away_mirrored_app();
    let init_snap = fx
        .app
        .sync
        .subscriber()
        .expect("sub")
        .remote_conversation("home-paging", "p-mirror-1")
        .expect("init snap");
    assert!(
        init_snap.has_more_above,
        "600-turn remote panel must report has_more_above"
    );
    let init_first_block = match &init_snap.status {
        horizon_core::sync::RemoteConversationStatus::Document(d) => d.blocks.first().expect("first").id.line(),
        _ => panic!("expected Document"),
    };

    let mut stream_idx = 0usize;
    let src_term = &fx.src_term;
    drive_input_to_top(
        &fx.ctx,
        &mut fx.app,
        fx.mirror_id,
        &mut fx.clock,
        input_kind,
        |_app, step| {
            if streaming && step % 2 == 0 {
                stream_idx += 1;
                src_term.write_input(&make_stream_chunk(stream_idx));
            }
        },
    );

    let load_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if streaming && stream_idx < 20 {
            stream_idx += 1;
            fx.src_term.write_input(&make_stream_chunk(stream_idx));
        }
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
        let snap = fx
            .app
            .sync
            .subscriber()
            .expect("sub")
            .remote_conversation("home-paging", "p-mirror-1")
            .expect("snap");
        let first_now = snap
            .history_document
            .as_ref()
            .and_then(|d| d.blocks.first().map(|b| b.id.line()));
        let is_moving = fx.app.panel_render_caches.conversation_views[&fx.mirror_id].is_scroll_animating();
        if first_now.is_some_and(|line| line < init_first_block) && !snap.loading_older && !is_moving {
            break;
        }
        assert!(
            Instant::now() < load_deadline,
            "AWAY streaming={streaming} input={input_kind:?}: timed out loading older page"
        );
        std::thread::sleep(Duration::from_millis(15));
    }

    let final_first = fx
        .app
        .sync
        .subscriber()
        .expect("sub")
        .remote_conversation("home-paging", "p-mirror-1")
        .expect("final snap")
        .history_document
        .as_ref()
        .expect("history_document")
        .blocks
        .first()
        .expect("first")
        .id
        .line();
    let v = fx
        .app
        .panel_render_caches
        .conversation_views
        .get(&fx.mirror_id)
        .expect("view");
    assert!(
        final_first < init_first_block,
        "AWAY streaming={streaming} input={input_kind:?}: older blocks must prepend ({final_first} < {init_first_block})"
    );
    assert!(
        !v.is_following_tail() && v.last_jump_to_live_rect().is_some(),
        "AWAY streaming={streaming} input={input_kind:?}: must stay off tail with Jump to live shown"
    );
    if !streaming {
        assert_steady_zero_repaints(
            &fx.ctx,
            &mut fx.app,
            &mut fx.clock,
            &format!("AWAY input={input_kind:?}"),
        );
    }
}

#[test]
fn local_and_mirrored_all_four_scroll_inputs_load_older_idle_and_streaming() {
    for streaming in [false, true] {
        for input_kind in ALL_INPUTS {
            verify_local_scroll_case(streaming, input_kind);
        }
    }
    for streaming in [false, true] {
        for input_kind in ALL_INPUTS {
            verify_away_scroll_case(streaming, input_kind);
        }
    }
}

#[test]
fn top_indicator_shows_history_available_before_request_and_proven_start_after_loading() {
    let (_temp, ctx, mut app, panel_id) = setup_paged_app(260, 120);
    app.sidebar_visible = false;
    if let Some(p) = app.board.panel_mut(panel_id) {
        p.layout.position = [40.0, 20.0];
        p.layout.size = [820.0, 620.0];
    }
    let mut clock = 1.0_f64;
    settle_paged_app(&ctx, &mut app, panel_id, &mut clock);
    app.canvas_view = CanvasViewState::default();
    for _ in 0..3 {
        let _ = step_panels_only(&ctx, &mut app, &mut clock, Vec::new());
    }

    app.panel_render_caches
        .conversation_views
        .get_mut(&panel_id)
        .expect("view")
        .set_scroll_offset_y(0.0);
    // The panel schedules the request after painting this frame.
    let before_request = step_panels_only(&ctx, &mut app, &mut clock, Vec::new());
    let texts = collect_output_texts(&before_request);
    assert!(texts.iter().any(|t| t == "Scroll up for earlier messages"), "{texts:?}");
    assert!(texts.iter().all(|t| !t.contains("Loading earlier messages")));

    scroll_to_top_and_wait_for_all_pages(&ctx, &mut app, panel_id, &mut clock, 1);
    settle_paged_app(&ctx, &mut app, panel_id, &mut clock);
    app.canvas_view = CanvasViewState::default();
    app.panel_render_caches
        .conversation_views
        .get_mut(&panel_id)
        .expect("view")
        .set_scroll_offset_y(0.0);
    let mut at_top = step_panels_only(&ctx, &mut app, &mut clock, Vec::new());
    for _ in 0..16 {
        at_top = step_panels_only(&ctx, &mut app, &mut clock, Vec::new());
    }
    let top_texts = collect_output_texts(&at_top);
    assert!(
        top_texts.iter().any(|t| t == "Start of conversation"),
        "top must say 'Start of conversation' when no older history exists"
    );
    let delay = at_top
        .viewport_output
        .get(&ViewportId::ROOT)
        .map_or(Duration::MAX, |vp| vp.repaint_delay);
    assert!(
        delay > Duration::ZERO,
        "steady frame at the top status row must request zero repaints (delay={delay:?})"
    );
}

fn find_text_screen_y(output: &FullOutput, needle: &str) -> Option<f32> {
    text_shapes(output)
        .into_iter()
        .find(|t| t.galley.text().contains(needle))
        .map(|t| t.pos.y)
}

#[test]
fn away_panel_without_history_capability_never_claims_start_of_conversation() {
    use super::conversation_paging::history_paging_supported_for_panel;
    use crate::conversation_view::{ConversationView, ConversationViewOptions, HistoryStart};
    use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node};

    const START: &str = "Start of conversation";
    const NOT_KEPT: &str = "Earlier messages are no longer kept";
    const NO_EARLIER: &str = "No earlier messages";

    let doc = std::sync::Arc::new(ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: BlockId::new(10),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
                text: "Old home reply".into(),
                style: InlineStyle::NONE,
                link: None,
            }])]),
        }],
        revision: 1,
        ..ConversationDocument::default()
    });
    let old_home_snap = horizon_core::sync::RemoteConversationSnapshot {
        status: horizon_core::sync::RemoteConversationStatus::Document(std::sync::Arc::clone(&doc)),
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
    let mut new_home_snap = old_home_snap.clone();
    new_home_snap.loaded_history_rows = 40;

    // Old hub (remote_history_supported = false) -> false even with new home.
    assert!(!history_paging_supported_for_panel(true, false, Some(&new_home_snap)));
    // New hub + old home (loaded_history_rows = 0) -> false.
    assert!(!history_paging_supported_for_panel(true, true, Some(&old_home_snap)));
    // New hub + new home -> true.
    assert!(history_paging_supported_for_panel(true, true, Some(&new_home_snap)));
    // Local panel -> always true.
    assert!(history_paging_supported_for_panel(false, false, None));

    let ctx = egui::Context::default();
    ctx.set_fonts(configure_fonts());
    let mut view = ConversationView::new(77);
    let mut top_texts = |history_paging_supported: bool, history_start: HistoryStart| {
        let mut out = ctx.run_ui(raw_input([820.0, 620.0], None), |ui| {
            let _ = view.show(
                ui,
                &doc,
                ConversationViewOptions {
                    history_paging_supported,
                    history_start,
                    ..ConversationViewOptions::default()
                },
            );
        });
        out.textures_delta.clear();
        collect_output_texts(&out)
    };

    for start in [HistoryStart::Proven, HistoryStart::RowsDropped, HistoryStart::Unknown] {
        let texts = top_texts(false, start);
        assert!(
            !texts
                .iter()
                .any(|t| [START, NOT_KEPT, NO_EARLIER].contains(&t.as_str())),
            "a panel without history capability must show no top status row ({start:?})"
        );
    }
    for (start, shown) in [
        (HistoryStart::Proven, START),
        (HistoryStart::RowsDropped, NOT_KEPT),
        (HistoryStart::Unknown, NO_EARLIER),
    ] {
        let texts = top_texts(true, start);
        for label in [START, NOT_KEPT, NO_EARLIER] {
            assert_eq!(
                texts.iter().any(|t| t == label),
                label == shown,
                "top status row for {start:?} must be exactly '{shown}' (examined '{label}')"
            );
        }
    }
}

fn assert_local_anchor_screen_y_holds_across_page_land() {
    let (_temp, ctx, mut app, panel_id) = setup_paged_app(260, 120);
    app.sidebar_visible = false;
    if let Some(p) = app.board.panel_mut(panel_id) {
        p.layout.position = [40.0, 20.0];
        p.layout.size = [820.0, 620.0];
    }
    let mut clock = 1.0_f64;
    settle_paged_app(&ctx, &mut app, panel_id, &mut clock);
    app.canvas_view = CanvasViewState::default();
    let _ = step_panels_only(&ctx, &mut app, &mut clock, Vec::new());

    let top_reserve = app
        .panel_render_caches
        .conversation_views
        .get(&panel_id)
        .expect("view")
        .top_reserve_height();
    let init_first = app
        .board
        .panel(panel_id)
        .expect("p")
        .conversation()
        .oldest_loaded_line()
        .expect("oldest");
    app.panel_render_caches
        .conversation_views
        .get_mut(&panel_id)
        .expect("view")
        .set_scroll_offset_y(top_reserve + 120.0);
    let before_out = step_panels_only(&ctx, &mut app, &mut clock, Vec::new());
    let anchor_text = collect_output_texts(&before_out)
        .into_iter()
        .find(|t| t.contains("Harbour turn ") || t.contains("Basin "))
        .expect("visible local anchor text");
    let before_y = find_text_screen_y(&before_out, &anchor_text).expect("local before_y");

    let deadline = Instant::now() + Duration::from_secs(10);
    let after_out = loop {
        let out = step_panels_only(&ctx, &mut app, &mut clock, Vec::new());
        let first_now = app
            .board
            .panel(panel_id)
            .expect("p")
            .conversation()
            .oldest_loaded_line()
            .expect("oldest");
        if first_now < init_first {
            break out;
        }
        assert!(Instant::now() < deadline, "local page did not land");
        std::thread::sleep(Duration::from_millis(15));
    };
    let after_y = find_text_screen_y(&after_out, &anchor_text).expect("local after_y");
    assert!(
        (after_y - before_y).abs() <= 0.5,
        "local anchor screen y shifted by {} pt (before={before_y}, after={after_y})",
        (after_y - before_y).abs()
    );
}

fn assert_away_anchor_screen_y_holds_across_page_land() {
    let mut fx = setup_away_mirrored_app();
    let away_reserve = fx
        .app
        .panel_render_caches
        .conversation_views
        .get(&fx.mirror_id)
        .expect("away view")
        .top_reserve_height();
    assert!(away_reserve > 0.0, "away panel must reserve top loading height");
    let init_away_first = fx
        .app
        .sync
        .subscriber()
        .expect("sub")
        .remote_conversation("home-paging", "p-mirror-1")
        .and_then(|s| match s.status {
            horizon_core::sync::RemoteConversationStatus::Document(d) => d.blocks.first().map(|b| b.id.line()),
            _ => None,
        })
        .expect("away first");
    fx.app
        .panel_render_caches
        .conversation_views
        .get_mut(&fx.mirror_id)
        .expect("away view")
        .set_scroll_offset_y(away_reserve + 120.0);
    let away_before = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    let away_anchor = collect_output_texts(&away_before)
        .into_iter()
        .find(|t| t.contains("Harbour turn ") || t.contains("Basin "))
        .expect("visible away anchor text");
    let away_before_y = find_text_screen_y(&away_before, &away_anchor).expect("away before_y");

    let deadline = Instant::now() + Duration::from_secs(10);
    let away_after = loop {
        let out = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
        let snap = fx
            .app
            .sync
            .subscriber()
            .expect("sub")
            .remote_conversation("home-paging", "p-mirror-1")
            .expect("snap");
        let first_now = snap
            .history_document
            .as_ref()
            .and_then(|d| d.blocks.first().map(|b| b.id.line()));
        if first_now.is_some_and(|l| l < init_away_first) && !snap.loading_older {
            break out;
        }
        assert!(Instant::now() < deadline, "away page did not land");
        std::thread::sleep(Duration::from_millis(15));
    };
    let away_after_y = find_text_screen_y(&away_after, &away_anchor).expect("away after_y");
    assert!(
        (away_after_y - away_before_y).abs() <= 0.5,
        "away anchor screen y shifted by {} pt (before={away_before_y}, after={away_after_y})",
        (away_after_y - away_before_y).abs()
    );
}

#[test]
fn anchor_screen_y_holds_within_half_point_across_page_land_local_and_away() {
    assert_local_anchor_screen_y_holds_across_page_land();
    assert_away_anchor_screen_y_holds_across_page_land();
}

#[test]
fn away_600_turn_panel_reaches_first_turn_and_start_of_conversation() {
    let mut fx = setup_away_mirrored_app();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        fx.app
            .panel_render_caches
            .conversation_views
            .get_mut(&fx.mirror_id)
            .expect("view")
            .set_scroll_offset_y(0.0);
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
        let snap = fx
            .app
            .sync
            .subscriber()
            .expect("sub")
            .remote_conversation("home-paging", "p-mirror-1")
            .expect("snap");
        if !snap.has_more_above && !snap.loading_older {
            break;
        }
        assert!(Instant::now() < deadline, "away 600-turn panel did not reach top");
        std::thread::sleep(Duration::from_millis(15));
    }

    fx.app
        .panel_render_caches
        .conversation_views
        .get_mut(&fx.mirror_id)
        .expect("view")
        .set_scroll_offset_y(0.0);
    let mut at_top = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    for _ in 0..8 {
        at_top = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    }
    let texts = collect_output_texts(&at_top);
    assert!(
        texts.iter().any(|t| t == "No earlier messages"),
        "away 600-turn panel at scroll_y=0 must show 'No earlier messages'"
    );
    assert!(
        !texts.iter().any(|t| t == "Start of conversation"),
        "an away panel has no proof of the true start and must not claim it"
    );
    assert!(
        texts
            .iter()
            .any(|t| t.to_ascii_lowercase().contains("harbour turn 0001")),
        "away 600-turn panel at scroll_y=0 must reach the true first turn (0001); got: {:?}",
        &texts[..texts.len().min(12)]
    );
    assert_steady_zero_repaints(&fx.ctx, &mut fx.app, &mut fx.clock, "AWAY 600-turn top");
}
