use std::time::{Duration, Instant};

use horizon_core::{Panel, PanelContent, PanelId, PanelKind, RuntimeState, StartupDecision, Terminal};
use tempfile::TempDir;

use crate::app::HorizonApp;
use crate::app::test_support::{fixture_config, raw_input, run_app_frame_with_input, test_app_with_config_and_startup};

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
