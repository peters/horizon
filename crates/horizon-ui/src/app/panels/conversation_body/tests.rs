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
