use std::time::{Duration, Instant};

use horizon_core::{Panel, PanelContent, PanelId, PanelKind, RuntimeState, StartupDecision, Terminal};
use tempfile::TempDir;

use crate::app::HorizonApp;
use crate::app::test_support::{
    drawn_texts, fixture_config, isolate_startup_background_workers, raw_input, run_app_frame_with_input,
    settle_startup_background_work, test_app_with_config_and_startup,
};

fn add_static_agent_panel(app: &mut HorizonApp, replay: &[u8], cwd: std::path::PathBuf, pos: [f32; 2]) -> PanelId {
    let ws = app
        .board
        .active_workspace
        .unwrap_or_else(|| app.board.create_workspace("tide-pool"));
    let terminal = Terminal::new_static(40, 120, 2000, false, replay, false);
    let next_id = app.board.panels.iter().map(|p| p.id.0).max().unwrap_or(0) + 1;
    let panel_id = PanelId(next_id);
    let mut panel = Panel::from_content(panel_id, ws, PanelKind::Claude, PanelContent::Terminal(terminal));
    panel.launch_cwd = Some(cwd);
    panel.layout.position = pos;
    panel.layout.size = [620.0, 480.0];
    app.board.panels.push(panel);
    app.board.workspace_mut(ws).expect("workspace").add_panel(panel_id);
    app.board.focus(panel_id);
    panel_id
}

fn wait_for_doc(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let _ = run_app_frame_with_input(ctx, app, raw_input([1440.0, 960.0], None));
        if app
            .board
            .panel(panel_id)
            .is_some_and(|panel| panel.conversation().current().is_some())
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out waiting for conversation document");
}

#[test]
fn desktop_conversation_image_cache_tracks_local_node_id_upload_scope() {
    let work_dir = TempDir::new().expect("work_dir");
    let mut config = fixture_config();
    config.features.conversation_view = true;
    config.sync.node_id = "tide-home-1".into();
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );

    let transcript_a = "\u{276f} Inspect chart\r\n\r\n\u{23fa} Here it is:\r\n  ![chart](chart-a.png)\r\n";
    let transcript_b = "\u{276f} Inspect chart\r\n\r\n\u{23fa} Here it is:\r\n  ![chart](chart-b.png)\r\n";
    let panel_a = add_static_agent_panel(
        &mut app,
        transcript_a.as_bytes(),
        work_dir.path().to_path_buf(),
        [40.0, 40.0],
    );
    let panel_b = add_static_agent_panel(
        &mut app,
        transcript_b.as_bytes(),
        work_dir.path().to_path_buf(),
        [700.0, 40.0],
    );
    wait_for_doc(&ctx, &mut app, panel_a);
    wait_for_doc(&ctx, &mut app, panel_b);
    let _ = run_app_frame_with_input(&ctx, &mut app, raw_input([1440.0, 960.0], None));

    let local_id_a = app.board.panel(panel_a).expect("panel a").local_id.clone();
    let local_id_b = app.board.panel(panel_b).expect("panel b").local_id.clone();
    assert_ne!(local_id_a, local_id_b);

    let scope_a = app
        .panel_render_caches
        .conversation_image_caches
        .get(&panel_a)
        .expect("cache a")
        .cache()
        .roots()
        .panel_upload
        .clone()
        .expect("panel a upload scope");
    let scope_b = app
        .panel_render_caches
        .conversation_image_caches
        .get(&panel_b)
        .expect("cache b")
        .cache()
        .roots()
        .panel_upload
        .clone()
        .expect("panel b upload scope");
    assert_eq!(scope_a.node_id(), "tide-home-1");
    assert_eq!(scope_a.panel_id(), local_id_a);
    assert_eq!(scope_b.node_id(), "tide-home-1");
    assert_eq!(scope_b.panel_id(), local_id_b);

    app.template_config.sync.node_id = "tide-home-2".into();
    let _ = run_app_frame_with_input(&ctx, &mut app, raw_input([1440.0, 960.0], None));
    let updated_scope_a = app
        .panel_render_caches
        .conversation_image_caches
        .get(&panel_a)
        .expect("cache a after node rename")
        .cache()
        .roots()
        .panel_upload
        .clone()
        .expect("updated upload scope");
    assert_eq!(updated_scope_a.node_id(), "tide-home-2");
    assert_eq!(updated_scope_a.panel_id(), local_id_a);
}

fn start_home_with_live_claude(
    tmp: &TempDir,
    replay: &[u8],
) -> (
    horizon_core::sync::SyncHomeService,
    horizon_core::sync::SyncSubscriber,
    Terminal,
) {
    use horizon_core::sync::{
        SyncDeviceRole, SyncHomeConfig, SyncHomeService, SyncNodeCatalog, SyncPanelKind, SyncPanelRegistration,
        SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
    };

    let mut home_cfg = SyncHomeConfig::new(tmp.path().join("home"), "home-node", "Home").with_port(0);
    (home_cfg.poll_interval, home_cfg.reconnect_min) = (Duration::from_millis(15), Duration::from_millis(40));
    home_cfg.enable_conversation_sync = true;
    let home = SyncHomeService::start(home_cfg).expect("start home");

    let home_term = Terminal::spawn(horizon_core::TerminalSpawnOptions {
        program: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), "sleep 30".to_owned()],
        cwd: Some(std::env::temp_dir()),
        rows: 30,
        cols: 120,
        cell_width: 8,
        cell_height: 17,
        scrollback_limit: 1000,
        window_id: 1,
        replay_bytes: replay.to_vec(),
        env: std::collections::HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn home terminal");
    let reg = SyncPanelRegistration::new(
        "remote-claude-1",
        "ws-1",
        "Agent 1",
        SyncPanelKind::Claude,
        Some(home_term.sync_handle()),
    );
    home.set_catalog(SyncNodeCatalog {
        workspaces: vec![SyncWorkspaceSummary {
            node_id: "home-node".into(),
            workspace_id: "ws-1".into(),
            name: "tide-pool".into(),
            color_idx: 0,
            position_x: 0.0,
            position_y: 40.0,
            layout: 0,
            sort_order: 0,
            cwd: String::new(),
            origin_label: String::new(),
        }],
        panels: vec![reg],
        ..SyncNodeCatalog::default()
    });

    let code = home.create_code(SyncDeviceRole::Full).expect("code");
    let mut s_cfg = SyncSubscriberConfig::new(
        &home.loopback_ws_url(),
        SyncSubscriberAuth::pairing_code(code.code()),
        tmp.path().join("away.db"),
        "dev-away",
        "Away",
        SyncDeviceRole::Full,
    );
    (s_cfg.poll_interval, s_cfg.reconnect_min) = (Duration::from_millis(15), Duration::from_millis(40));
    s_cfg.enable_conversation_sync = true;
    let sub = SyncSubscriber::start(s_cfg).expect("sub");

    let deadline = Instant::now() + Duration::from_secs(5);
    while !sub.hub_supports_conversation() {
        assert!(Instant::now() < deadline, "timed out waiting for conversation-v1");
        std::thread::sleep(Duration::from_millis(15));
    }
    sub.set_conversation_subscriptions(vec![horizon_core::sync::SyncPanelRef {
        node_id: "home-node".into(),
        panel_id: "remote-claude-1".into(),
    }]);
    while !sub
        .remote_conversation("home-node", "remote-claude-1")
        .is_some_and(|s| matches!(s.status, horizon_core::sync::RemoteConversationStatus::Document(_)))
    {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for remote conversation doc"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
    (home, sub, home_term)
}

fn render_away_conversation_frame(
    replay: &[u8],
    why_strip_enabled: bool,
) -> (super::ConversationBodyOutcome, egui::FullOutput) {
    use horizon_core::AgentProcessLife;

    let tmp = TempDir::new().expect("tmp");
    let (home, sub, _home_term) = start_home_with_live_claude(&tmp, replay);

    // Build an away mirror panel whose local ConversationSource has never been updated
    // (its local process_life is NotStarted, which previously defaulted to process_alive=false).
    let (mirror_term, _handle) = Terminal::spawn_synced_mirror(30, 120, 1000);
    let mut panel = Panel::from_content(
        PanelId(10_001),
        horizon_core::WorkspaceId(1),
        PanelKind::Claude,
        PanelContent::Terminal(mirror_term),
    );
    assert_eq!(panel.conversation().process_life(), AgentProcessLife::NotStarted);

    let ctx = egui::Context::default();
    let worker = horizon_core::ConversationWorker::new();
    let image_worker = horizon_core::conversation_assets::ConversationImageWorker::new();
    let mut image_caches = std::collections::HashMap::new();
    let mut composer_image_caches = std::collections::HashMap::new();
    let mut conv_view = crate::conversation_view::ConversationView::new(panel.id.0);
    let mut composer = crate::conversation_composer::ComposerWidgetState::new();
    let repaint_hook: horizon_core::RepaintHook = std::sync::Arc::new(|| {});
    let embed_opener = super::default_conversation_embed_opener();
    let primary_selection = crate::primary_selection::PrimarySelection::default();
    let clipboard_images = crate::clipboard_image::ClipboardImages::new();
    let mut find_state = super::super::ConversationFindState::default();
    let find_worker = horizon_core::ConversationFindWorker::new();
    let mut sent_file_downloads = crate::app::sync::file_download::ConversationFileDownloads::default();
    let mut outcome = None;
    let mut full = ctx.run_ui(raw_input([900.0, 640.0], None), |ui| {
        let mut input_blocked_triggered = false;
        let mut reconnect_requested = false;
        let avail = ui.available_rect_before_wrap();
        outcome = Some(super::show_conversation_body(
            ui,
            &mut panel,
            true,
            true,
            true,
            &mut conv_view,
            &mut find_state,
            &mut composer,
            false,
            Some("away-node"),
            None,
            None,
            None,
            false,
            &worker,
            &find_worker,
            &mut image_caches,
            &mut composer_image_caches,
            &image_worker,
            &embed_opener,
            &repaint_hook,
            1,
            super::super::conversation_why::WhyGoalFrame {
                body_rect: avail,
                pty_body_size: avail.size(),
                why_strip_enabled,
                resolved_summary: None,
                prepared_doc: super::super::conversation_why::PreparedConversationDoc::Unchecked,
            },
            None,
            Some((&sub, "home-node", "remote-claude-1")),
            &mut sent_file_downloads,
            true,
            0.0,
            false,
            crate::terminal_widget::ConversationPtyPolicy::default(),
            crate::terminal_widget::TerminalKeyboardContext {
                keyboard_events: &[],
                primary_selection: &primary_selection,
                clipboard_images: &clipboard_images,
                local_ssh_reconnect_enabled: false,
                reconnect_requested: &mut reconnect_requested,
                input_blocked: false,
                input_blocked_triggered: &mut input_blocked_triggered,
                predictive_echo_now: None,
                pasted_path_out: None,
            },
        ));
    });
    full.textures_delta.clear();
    drop(sub);
    drop(home);
    (outcome.expect("rendered"), full)
}

#[test]
fn away_panel_with_remote_conversation_document_is_live_not_ended() {
    use horizon_core::PanelAgentState;

    let replay = b"\x1b[?2004h\xe2\x9d\xaf Check tide-pool\r\n\r\n\xe2\x8f\xba All checks pass.\r\n";
    let (outcome, _full) = render_away_conversation_frame(replay, true);

    match outcome {
        super::ConversationBodyOutcome::Rendered { agent_state, .. } => {
            assert_eq!(
                agent_state,
                PanelAgentState::WaitingForInput,
                "live away panel with remote conversation document must not report Exited"
            );
        }
        super::ConversationBodyOutcome::Fallback => {
            panic!("expected remote conversation document to render, got Fallback");
        }
    }
}

#[test]
fn away_panel_with_remote_conversation_renders_live_and_lane_row_together() {
    use horizon_core::PanelAgentState;

    let replay = "\x1b[?2004h\
        \u{276f} Check buoy offsets.\r\n\r\n\
        \u{23fa} Checked all four harbour stations.\r\n\r\n\
          [lane buoy-parser] working | title: Tide offsets | next: run tests\r\n\r\n\
        \u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\r\n\
        \u{276f} \r\n\
        \u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\r\n";
    let (outcome, full) = render_away_conversation_frame(replay.as_bytes(), true);

    match outcome {
        super::ConversationBodyOutcome::Rendered { agent_state, .. } => {
            assert_eq!(
                agent_state,
                PanelAgentState::WaitingForInput,
                "live away panel with trailing lane row must report WaitingForInput, not Exited"
            );
        }
        super::ConversationBodyOutcome::Fallback => {
            panic!("expected remote conversation document to render, got Fallback");
        }
    }

    let texts = drawn_texts(&full);
    assert!(
        texts.iter().any(|t| t.text == "Working buoy-parser run tests"),
        "expected drawn lane row text on live away panel, got: {texts:?}"
    );
    assert!(
        !texts.iter().any(|t| t.text.contains("[lane buoy-parser]")),
        "raw lane syntax must not be drawn on live away panel when why strip is enabled"
    );
}

fn setup_settled_lane_panel(
    why_strip_enabled: bool,
    transcript: &[u8],
    cwd: std::path::PathBuf,
) -> (TempDir, egui::Context, HorizonApp, PanelId, f64, egui::FullOutput) {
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
    let panel_id = add_static_agent_panel(&mut app, transcript, cwd, [40.0, 40.0]);
    let mut clock = 1.0_f64;
    let mut last_output = None;
    settle_startup_background_work(&mut app, &[panel_id], |app| {
        clock += 0.25;
        let mut input = raw_input([1280.0, 820.0], None);
        input.time = Some(clock);
        last_output = Some(run_app_frame_with_input(&ctx, app, input));
    });
    (temp, ctx, app, panel_id, clock, last_output.expect("settled frame"))
}

#[test]
fn conversation_body_wires_why_strip_flag_to_lane_rows_and_settles_idle() {
    let transcript = "\x1b[?2004h\
        \u{276f} Check buoy offsets.\r\n\r\n\
        \u{23fa} Checked all four harbour stations.\r\n\r\n\
          [lane buoy-parser] working | title: Tide offsets | next: run tests\r\n\r\n\
        \u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\r\n\
        \u{276f} \r\n\
        \u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\r\n";

    let work_dir = TempDir::new().expect("work_dir");

    // Flag ON: drawn lane row replaces raw syntax, and settled idle frames build zero layouts and zero repaints.
    let (_t_on, ctx_on, mut app_on, panel_on, mut clock_on, out_on) =
        setup_settled_lane_panel(true, transcript.as_bytes(), work_dir.path().to_path_buf());
    let texts_on = drawn_texts(&out_on);
    assert!(
        texts_on.iter().any(|t| t.text == "Working buoy-parser run tests"),
        "expected drawn lane row text with flag ON, got: {texts_on:?}"
    );
    assert!(
        !texts_on.iter().any(|t| t.text.contains("[lane buoy-parser]")),
        "raw lane line syntax must not be drawn with flag ON"
    );

    // Release composer focus so egui's TextEdit caret blink does not schedule wakeups,
    // and let focus-change animations finish before asserting zero idle repaints.
    app_on
        .panel_render_caches
        .conversation_composers
        .get_mut(&panel_on)
        .expect("composer")
        .release_focus(&ctx_on);
    for _ in 0..2 {
        clock_on += 0.25;
        let mut input = raw_input([1280.0, 820.0], None);
        input.time = Some(clock_on);
        let _ = run_app_frame_with_input(&ctx_on, &mut app_on, input);
    }

    app_on
        .panel_render_caches
        .conversation_views
        .get_mut(&panel_on)
        .expect("conversation view")
        .reset_layout_stats();
    for step in 0..10 {
        clock_on += 0.25;
        let mut input = raw_input([1280.0, 820.0], None);
        input.time = Some(clock_on);
        let out = run_app_frame_with_input(&ctx_on, &mut app_on, input);
        let view = &app_on.panel_render_caches.conversation_views[&panel_on];
        assert_eq!(view.last_frame_shaped_galleys(), 0, "idle step {step} shaped galleys");
        assert_eq!(view.layout_stats().misses, 0, "idle step {step} had cache misses");
        let delay = out
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map_or(Duration::MAX, |vp| vp.repaint_delay);
        assert!(
            delay >= Duration::from_millis(900),
            "idle step {step} requested unexpected repaint: {delay:?}"
        );
    }

    // Flag OFF: raw `[lane ...]` paragraph stays visible.
    let (_t_off, _ctx_off, _app_off, _panel_off, _clock_off, out_off) =
        setup_settled_lane_panel(false, transcript.as_bytes(), work_dir.path().to_path_buf());
    let texts_off = drawn_texts(&out_off);
    assert!(
        texts_off.iter().any(|t| t.text.contains("[lane buoy-parser] working")),
        "expected raw lane line with flag OFF, got: {texts_off:?}"
    );
    assert!(
        !texts_off.iter().any(|t| t.text == "Working buoy-parser run tests"),
        "lane row must not render when features.conversation_why_strip is false"
    );
}

#[test]
fn away_unavailable_and_disabled_open_render_typed_reasons_with_zero_idle_repaints() {
    use horizon_conversation::{
        AssetRef, Block, BlockBody, BlockId, ConversationDocumentBuilder, Embed, EmbedKind, Node,
    };
    use horizon_core::conversation_assets::ConversationImageWorker;
    use horizon_core::{Panel, PanelId, PanelKind, RepaintHook, Terminal};

    let mut builder = ConversationDocumentBuilder::new(1).has_conversation_form(true);
    builder
        .push_block(Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![
                Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: AssetRef::new("/home/demo/tide-pool/chart.gif"),
                    width: 0,
                    height: 0,
                    fallback: "4.0 KB".to_owned(),
                }),
                Node::Embed(Embed {
                    kind: EmbedKind::Other("pdf".to_owned()),
                    asset: AssetRef::new("/home/demo/tide-pool/notes.pdf"),
                    width: 0,
                    height: 0,
                    fallback: "18 KB".to_owned(),
                }),
            ]),
        })
        .expect("valid block");
    let doc = builder.build();

    let ctx = egui::Context::default();
    let mut init = ctx.run_ui(egui::RawInput::default(), |_| {});
    init.textures_delta.clear();

    let (mirror_term, _handle) = Terminal::spawn_synced_mirror(24, 80, 1000);
    let panel = Panel::from_content(
        PanelId(77),
        horizon_core::WorkspaceId(1),
        PanelKind::Claude,
        horizon_core::PanelContent::Terminal(mirror_term),
    );
    let mut conv_view = crate::conversation_view::ConversationView::new(77);
    let mut image_caches = std::collections::HashMap::new();
    let image_worker = ConversationImageWorker::new();
    let repaint_hook: RepaintHook = std::sync::Arc::new(|| {});
    let sent_file_downloads = crate::app::sync::file_download::ConversationFileDownloads::default();

    let mut full = None;
    for frame_idx in 1..=3u64 {
        let mut out = ctx.run_ui(raw_input([900.0, 640.0], None), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = super::images::show_conversation_list_with_images(
                    ui,
                    &panel,
                    &mut conv_view,
                    &doc,
                    crate::conversation_view::ConversationViewOptions::default(),
                    0,
                    None,
                    &mut image_caches,
                    &image_worker,
                    &repaint_hook,
                    frame_idx,
                    None,
                    0,
                    &sent_file_downloads,
                    None,
                    None,
                );
            });
        });
        out.textures_delta.clear();
        full = Some(out);
    }
    let full = full.expect("settled frame");

    let texts = drawn_texts(&full);
    assert!(
        texts
            .iter()
            .any(|t| t.text.contains("Picture not loaded: stream not ready")),
        "mirrored panel without ready stream must paint typed stream-not-ready reason, got: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.text.contains("notes.pdf")),
        "unknown-kind file row must paint its file name, got: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.text == "Open"),
        "unknown-kind file row must still paint disabled Open, got: {texts:?}"
    );
    let delay = full
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .map_or(Duration::MAX, |vp| vp.repaint_delay);
    assert!(
        delay >= Duration::from_secs(60),
        "unavailable away panel at rest must request zero repaints, got {delay:?}"
    );
}
