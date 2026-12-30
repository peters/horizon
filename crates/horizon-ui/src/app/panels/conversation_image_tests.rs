use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use egui::{Event, FullOutput, Modifiers, PointerButton, Pos2, Rect};
use horizon_conversation::{AssetRef, ComposerAction};
use horizon_core::{
    Panel, PanelAgentState, PanelContent, PanelId, PanelKind, PanelView, RuntimeState, StartupDecision, Terminal,
};
use tempfile::TempDir;

use super::super::frame_stats::FrameStats;
use super::super::test_support::{
    dropped_file, find_conversation_embed, fixture_config, isolate_startup_background_workers, raw_input,
    run_app_frame_with_input, settle_failed_conversation_embed, settle_startup_background_work,
    test_app_with_config_and_startup,
};
use crate::app::HorizonApp;

// Tall enough to keep the picture caption's Open button inside the viewport under the 76 px two-row head,
// with the transcript at its top (the 1-line composer leaves room for the whole picture turn).
const VIEWPORT: [f32; 2] = [1440.0, 1080.0];

fn make_png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut buf, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("png header");
        let pixel_count = (width as usize) * (height as usize);
        let mut data = Vec::with_capacity(pixel_count * 4);
        for _ in 0..pixel_count {
            data.extend_from_slice(&rgba);
        }
        writer.write_image_data(&data).expect("png data");
    }
    buf
}

fn frame(ctx: &egui::Context, app: &mut HorizonApp, events: Vec<Event>) -> FullOutput {
    frame_at(ctx, app, events, None)
}

fn frame_at(ctx: &egui::Context, app: &mut HorizonApp, events: Vec<Event>, time_secs: Option<f64>) -> FullOutput {
    let mut input = raw_input(VIEWPORT, None);
    input.events = events;
    input.time = time_secs;
    run_app_frame_with_input(ctx, app, input)
}

fn click_at(ctx: &egui::Context, app: &mut HorizonApp, pos: Pos2) -> FullOutput {
    let _ = frame(
        ctx,
        app,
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
    frame(
        ctx,
        app,
        vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
    )
}

fn collect_texts(output: &FullOutput) -> Vec<(String, Rect)> {
    let mut found = Vec::new();
    for clipped in &output.shapes {
        collect_shape_texts(&clipped.shape, &mut found);
    }
    found
}

fn collect_shape_texts(shape: &egui::Shape, out: &mut Vec<(String, Rect)>) {
    match shape {
        egui::Shape::Text(text_shape) => {
            out.push((text_shape.galley.text().to_owned(), text_shape.visual_bounding_rect()));
        }
        egui::Shape::Vec(shapes) => {
            for inner in shapes {
                collect_shape_texts(inner, out);
            }
        }
        _ => {}
    }
}

fn find_text_rect(output: &FullOutput, needle: &str) -> Option<Rect> {
    collect_texts(output)
        .into_iter()
        .find(|(text, _)| text.contains(needle))
        .map(|(_, rect)| rect)
}

fn add_agent_panel(
    app: &mut HorizonApp,
    replay: &[u8],
    cwd: Option<PathBuf>,
    pos: [f32; 2],
    size: [f32; 2],
) -> PanelId {
    let ws = app
        .board
        .active_workspace
        .unwrap_or_else(|| app.board.create_workspace("tide-pool"));
    let terminal = Terminal::new_static(40, 120, 2000, false, replay, false);
    let next_id = app.board.panels.iter().map(|p| p.id.0).max().unwrap_or(0) + 1;
    let panel_id = PanelId(next_id);
    let mut panel = Panel::from_content(panel_id, ws, PanelKind::Claude, PanelContent::Terminal(terminal));
    panel.launch_cwd = cwd;
    panel.layout.position = pos;
    panel.layout.size = size;
    app.board.panels.push(panel);
    app.board.workspace_mut(ws).expect("workspace").add_panel(panel_id);
    app.board.focus(panel_id);
    panel_id
}

fn wait_for_conversation_doc(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId) -> FullOutput {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let output = frame(ctx, app, Vec::new());
        let ready = app
            .board
            .panel(panel_id)
            .is_some_and(|panel| panel.conversation().current().is_some());
        if ready {
            return output;
        }
        assert!(Instant::now() < deadline, "timed out waiting for conversation document");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_for_uploaded(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId, asset: &AssetRef) -> FullOutput {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let output = frame(ctx, app, Vec::new());
        let uploaded = app
            .panel_render_caches
            .conversation_image_caches
            .get(&panel_id)
            .is_some_and(|state| state.cache().has_uploaded_texture(asset));
        if uploaded {
            // One settle frame so the uploaded texture paints and idle state settles.
            let _ = frame(ctx, app, Vec::new());
            return output;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for uploaded texture for {}",
            asset.as_str()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn agent_panel_shows_picture_in_folder_placeholder_then_uploaded_and_opens_through_resolver() {
    let files_dir = TempDir::new().expect("tempdir");
    let png_path = files_dir.path().join("harbour-chart.png");
    fs::write(&png_path, make_png(320, 180, [48, 128, 210, 255])).expect("write png");

    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );

    let opened_count = Arc::new(AtomicUsize::new(0));
    let opened_counter = Arc::clone(&opened_count);
    app.conversation_embed_opener = Arc::new(move |_path: &Path| {
        opened_counter.fetch_add(1, Ordering::SeqCst);
    });

    let transcript = "\u{276f} Show the harbour chart.\r\n\r\n\u{23fa} Here is the chart:\r\n  ![Harbour chart](harbour-chart.png)\r\n";
    let panel_id = add_agent_panel(
        &mut app,
        transcript.as_bytes(),
        Some(files_dir.path().to_path_buf()),
        [40.0, 40.0],
        [760.0, 560.0],
    );

    let _ = wait_for_conversation_doc(&ctx, &mut app, panel_id);
    let asset = AssetRef::new("harbour-chart.png");

    // Cache is lazily constructed for the panel with an embed; first frame starts
    // with a placeholder and requests probe/decode on the shared worker.
    let state = app
        .panel_render_caches
        .conversation_image_caches
        .get(&panel_id)
        .expect("image cache constructed for panel with embed");
    assert!(
        state.cache().stats().header_probes > 0
            || state.cache().stats().decode_requests > 0
            || state.cache().has_uploaded_texture(&asset),
        "first frame must schedule header/decode work"
    );

    let _ = wait_for_uploaded(&ctx, &mut app, panel_id, &asset);
    let state = app
        .panel_render_caches
        .conversation_image_caches
        .get(&panel_id)
        .expect("image cache");
    assert!(state.cache().has_uploaded_texture(&asset));
    assert!(state.cache().texture_bytes_used() > 0);

    // Idle frames with uploaded pictures must not request repaints from the
    // picture cache or image worker (and no new decode or upload work happens).
    let uploads_before = state.cache().stats().uploads;
    let repaints_before = state.total_repaint_requests();
    let mut idle_out = frame_at(&ctx, &mut app, Vec::new(), Some(0.5));
    for step in 2..=6 {
        idle_out = frame_at(&ctx, &mut app, Vec::new(), Some(f64::from(step) * 0.5));
    }
    let state_after = app
        .panel_render_caches
        .conversation_image_caches
        .get(&panel_id)
        .expect("image cache");
    assert_eq!(state_after.cache().stats().uploads, uploads_before);
    assert_eq!(
        state_after.total_repaint_requests(),
        repaints_before,
        "idle panel with uploaded picture must emit zero picture-driven repaint requests"
    );
    assert_eq!(state_after.cache().in_flight_count(), 0);

    // Clicking Open on the picture shows it in the preview window of Horizon, not in another program.
    let open_rect = find_text_rect(&idle_out, "Open").expect("Open control on picture caption");
    let _ = click_at(&ctx, &mut app, open_rect.center());
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut time = 4.0;
    loop {
        time += 0.1;
        let out = frame_at(&ctx, &mut app, Vec::new(), Some(time));
        if find_text_rect(&out, "Open in the image viewer").is_some() {
            break;
        }
        assert!(Instant::now() < deadline, "the preview window did not show the picture");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(opened_count.load(Ordering::SeqCst), 0);
}

#[test]
fn agent_panel_shows_sent_file_marker_outside_folder() {
    let work_dir = TempDir::new().expect("work_dir");
    let sent_dir = TempDir::new().expect("sent_dir");
    let sent_png = sent_dir.path().join("outside-render.png");
    fs::write(&sent_png, make_png(240, 120, [180, 96, 48, 255])).expect("write sent png");

    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );

    let transcript = format!(
        "\u{276f} Render the chart.\r\n\r\n\u{23fa} Ready: \u{203a} [image] {} (2.4 KB)\r\n",
        sent_png.display()
    );
    let panel_id = add_agent_panel(
        &mut app,
        transcript.as_bytes(),
        Some(work_dir.path().to_path_buf()),
        [40.0, 40.0],
        [760.0, 560.0],
    );

    let _ = wait_for_conversation_doc(&ctx, &mut app, panel_id);
    let asset = AssetRef::new(sent_png.display().to_string());
    let _ = wait_for_uploaded(&ctx, &mut app, panel_id, &asset);

    let state = app
        .panel_render_caches
        .conversation_image_caches
        .get(&panel_id)
        .expect("image cache");
    assert!(
        state.cache().has_uploaded_texture(&asset),
        "agent sent-file marker outside panel folder must render"
    );
}

#[test]
fn agent_panel_refused_path_shows_unavailable_and_opens_nothing() {
    let work_dir = TempDir::new().expect("work_dir");
    let outside_dir = TempDir::new().expect("outside_dir");
    let secret_png = outside_dir.path().join("outside-secret.png");
    fs::write(&secret_png, make_png(64, 64, [200, 40, 40, 255])).expect("write secret png");
    // The home serves the temp folder for file previews, so the plain path would load. No source
    // accepts a path that leaves the launch folder with `..`.
    let refused_path = Path::new("..")
        .join(outside_dir.path().file_name().expect("folder name"))
        .join("outside-secret.png");
    assert!(
        work_dir.path().join(&refused_path).is_file(),
        "the refused picture exists"
    );

    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );

    let opened_count = Arc::new(AtomicUsize::new(0));
    let opened_counter = Arc::clone(&opened_count);
    app.conversation_embed_opener = Arc::new(move |_path: &Path| {
        opened_counter.fetch_add(1, Ordering::SeqCst);
    });

    let transcript = format!(
        "\u{276f} Show image.\r\n\r\n\u{23fa} Result:\r\n  ![Secret]({})\r\n",
        refused_path.display()
    );
    let panel_id = add_agent_panel(
        &mut app,
        transcript.as_bytes(),
        Some(work_dir.path().to_path_buf()),
        [40.0, 40.0],
        [760.0, 560.0],
    );

    let initial_out = wait_for_conversation_doc(&ctx, &mut app, panel_id);
    let asset = AssetRef::new(refused_path.display().to_string());
    let embed = find_conversation_embed(&app, panel_id, &asset).expect("refused embed in doc");
    let (output, failure) = settle_failed_conversation_embed(&mut app, panel_id, &embed, Some(initial_out), |app| {
        frame(&ctx, app, Vec::new())
    });
    assert_eq!(
        failure,
        horizon_core::conversation_assets::ImageLoadFailure::Refused,
        "path outside every source must settle to Refused"
    );

    assert!(
        find_text_rect(&output, "Image unavailable").is_some(),
        "path outside every source must show 'Image unavailable'"
    );
    assert!(
        find_text_rect(&output, "Open").is_none(),
        "refused path must not offer an Open control"
    );

    // Even if open_asset is invoked directly for the refused path, the resolver refuses it.
    let roots = app
        .panel_render_caches
        .conversation_image_caches
        .get(&panel_id)
        .expect("cache")
        .cache()
        .roots()
        .clone();
    let _ = app
        .conversation_image_worker
        .open_asset(asset, roots, Arc::clone(&app.conversation_embed_opener));
    assert!(app.conversation_image_worker.shutdown_and_wait(Duration::from_secs(2)));
    assert_eq!(
        opened_count.load(Ordering::SeqCst),
        0,
        "no file may be opened for a path outside allowed sources"
    );
}

#[test]
fn terminal_view_requests_nothing_and_switching_releases_textures() {
    let work_dir = TempDir::new().expect("work_dir");
    fs::write(work_dir.path().join("pic.png"), make_png(120, 80, [40, 160, 120, 255])).expect("write png");

    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );

    let transcript = "\u{276f} Show pic.\r\n\r\n\u{23fa} Here:\r\n  ![Pic](pic.png)\r\n";
    let panel_id = add_agent_panel(
        &mut app,
        transcript.as_bytes(),
        Some(work_dir.path().to_path_buf()),
        [40.0, 40.0],
        [760.0, 560.0],
    );

    // Start in Terminal view: nothing is requested and image worker stays idle.
    app.board
        .panel_mut(panel_id)
        .expect("panel")
        .set_view(PanelView::Terminal);
    for _ in 0..3 {
        let _ = frame(&ctx, &mut app, Vec::new());
    }
    assert!(
        !app.panel_render_caches
            .conversation_image_caches
            .contains_key(&panel_id),
        "Terminal view must not construct an image cache"
    );
    assert!(
        !app.conversation_image_worker.is_running(),
        "Terminal view must not start the image worker"
    );

    // Switch to Conversation view: picture uploads.
    app.set_panel_conversation_view(&ctx, panel_id, PanelView::Conversation);
    let _ = wait_for_conversation_doc(&ctx, &mut app, panel_id);
    let asset = AssetRef::new("pic.png");
    let _ = wait_for_uploaded(&ctx, &mut app, panel_id, &asset);
    assert!(
        app.panel_render_caches
            .conversation_image_caches
            .contains_key(&panel_id)
    );

    // Switch back to Terminal view: image cache is immediately dropped.
    app.set_panel_conversation_view(&ctx, panel_id, PanelView::Terminal);
    assert!(
        !app.panel_render_caches
            .conversation_image_caches
            .contains_key(&panel_id),
        "switching to Terminal view must drop the image cache and release textures"
    );
}

#[test]
fn panel_close_with_queued_jobs_returns_at_once() {
    let work_dir = TempDir::new().expect("work_dir");
    let mut lines = String::from("\u{276f} Show ten images.\r\n\r\n\u{23fa} Images:\r\n");
    for i in 0..10 {
        let name = format!("img-{i}.png");
        fs::write(work_dir.path().join(&name), make_png(640, 480, [30, 90, 180, 255])).expect("write png");
        let _ = write!(lines, "  ![Image {i}]({name})\r\n");
    }

    let mut best_close = Duration::MAX;
    for _ in 0..3 {
        let mut config = fixture_config();
        config.features.conversation_view = true;
        let (_temp, ctx, mut app) = test_app_with_config_and_startup(
            &config,
            StartupDecision::Ephemeral {
                runtime_state: Box::new(RuntimeState::default()),
            },
        );

        let panel_id = add_agent_panel(
            &mut app,
            lines.as_bytes(),
            Some(work_dir.path().to_path_buf()),
            [40.0, 40.0],
            [760.0, 720.0],
        );
        let _ = wait_for_conversation_doc(&ctx, &mut app, panel_id);
        let _ = frame(&ctx, &mut app, Vec::new());

        let started = Instant::now();
        app.panels_to_close.push(panel_id);
        app.apply_panel_transitions(&ctx);
        best_close = best_close.min(started.elapsed());
        assert!(
            !app.panel_render_caches
                .conversation_image_caches
                .contains_key(&panel_id)
        );
    }
    assert!(
        best_close < Duration::from_millis(500),
        "closing a panel with queued image jobs must return promptly (best={best_close:?})"
    );
}

#[test]
fn flag_off_constructs_no_image_cache_or_worker_and_panel_without_embeds_stays_lazy() {
    let work_dir = TempDir::new().expect("work_dir");
    fs::write(work_dir.path().join("pic.png"), make_png(64, 64, [90, 140, 220, 255])).expect("write png");
    let transcript = "\u{276f} Show pic.\r\n\r\n\u{23fa} Here:\r\n  ![Pic](pic.png)\r\n";

    // Flag off: constructs nothing.
    let mut config_off = fixture_config();
    config_off.features.conversation_view = false;
    let (_temp_off, ctx_off, mut app_off) = test_app_with_config_and_startup(
        &config_off,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    let _ = add_agent_panel(
        &mut app_off,
        transcript.as_bytes(),
        Some(work_dir.path().to_path_buf()),
        [40.0, 40.0],
        [760.0, 560.0],
    );
    for _ in 0..3 {
        let _ = frame(&ctx_off, &mut app_off, Vec::new());
    }
    assert!(app_off.panel_render_caches.conversation_views.is_empty());
    assert!(app_off.panel_render_caches.conversation_image_caches.is_empty());
    assert!(!app_off.conversation_image_worker.is_running());

    // Flag on, document without embeds: constructs ConversationView, but no image cache or worker.
    let mut config_on = fixture_config();
    config_on.features.conversation_view = true;
    let (_temp_on, ctx_on, mut app_on) = test_app_with_config_and_startup(
        &config_on,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    let text_only = "\u{276f} Hello.\r\n\r\n\u{23fa} Plain answer without pictures.\r\n";
    let panel_id = add_agent_panel(
        &mut app_on,
        text_only.as_bytes(),
        Some(work_dir.path().to_path_buf()),
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_conversation_doc(&ctx_on, &mut app_on, panel_id);
    let _ = frame(&ctx_on, &mut app_on, Vec::new());
    assert!(app_on.panel_render_caches.conversation_views.contains_key(&panel_id));
    assert!(app_on.panel_render_caches.conversation_image_caches.is_empty());
    assert!(!app_on.conversation_image_worker.is_running());
}

#[test]
fn panel_moved_offscreen_releases_textures_and_reloads_when_returned() {
    let work_dir = TempDir::new().expect("work_dir");
    fs::write(
        work_dir.path().join("chart.png"),
        make_png(200, 120, [60, 180, 140, 255]),
    )
    .expect("write png");
    let transcript = "\u{276f} Show chart.\r\n\r\n\u{23fa} Here:\r\n  ![Chart](chart.png)\r\n";

    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    let panel_id = add_agent_panel(
        &mut app,
        transcript.as_bytes(),
        Some(work_dir.path().to_path_buf()),
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_conversation_doc(&ctx, &mut app, panel_id);
    let asset = AssetRef::new("chart.png");
    let _ = wait_for_uploaded(&ctx, &mut app, panel_id, &asset);

    // Pan canvas far away so the panel is off-screen.
    let saved_offset = app.canvas_view.pan_offset;
    app.canvas_view.pan_offset = [-5000.0, -5000.0];
    let _ = frame(&ctx, &mut app, Vec::new());
    let state = app
        .panel_render_caches
        .conversation_image_caches
        .get(&panel_id)
        .expect("cache kept with probed dimensions");
    assert_eq!(state.cache().texture_bytes_used(), 0);
    assert_eq!(state.cache().uploaded_texture_count(), 0);
    assert_eq!(state.cache().in_flight_count(), 0);

    // Pan back: texture reloads cleanly.
    app.canvas_view.pan_offset = saved_offset;
    let _ = wait_for_uploaded(&ctx, &mut app, panel_id, &asset);
    let state = app
        .panel_render_caches
        .conversation_image_caches
        .get(&panel_id)
        .expect("cache");
    assert!(state.cache().has_uploaded_texture(&asset));
}

fn build_six_panel_board(work_dir: &Path, with_pictures: bool) -> (TempDir, egui::Context, HorizonApp, Vec<PanelId>) {
    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    isolate_startup_background_workers(&mut app);
    app.initial_pan_done = true;
    let mut ids = Vec::new();
    for p in 0_u8..6 {
        let col = f32::from(p % 3);
        let row = f32::from(p / 3);
        let mut text = format!("\u{276f} Panel {p} summary.\r\n\r\n\u{23fa} Report for panel {p}:\r\n");
        for i in 0_u8..5 {
            if with_pictures {
                let _ = write!(text, "  ![Panel {p} picture {i}](p{p}-img{i}.png)\r\n");
            } else {
                let _ = write!(text, "  Section {i}: synthetic harbour report paragraph.\r\n");
            }
        }
        let id = add_agent_panel(
            &mut app,
            text.as_bytes(),
            Some(work_dir.to_path_buf()),
            [20.0 + col * 360.0, 20.0 + row * 360.0],
            [340.0, 340.0],
        );
        ids.push(id);
    }
    for &id in &ids {
        let _ = wait_for_conversation_doc(&ctx, &mut app, id);
    }
    settle_startup_background_work(&mut app, &ids, |app| {
        let _ = frame(&ctx, app, Vec::new());
    });
    if with_pictures {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let _out = frame(&ctx, &mut app, Vec::new());
            let all_ready = ids.iter().all(|id| {
                app.panel_render_caches
                    .conversation_image_caches
                    .get(id)
                    .is_some_and(|s| s.cache().in_flight_count() == 0 && s.cache().stats().uploads > 0)
            });
            if all_ready {
                break;
            }
            assert!(Instant::now() < deadline, "timed out settling 6x5 picture panels");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    settle_startup_background_work(&mut app, &ids, |app| {
        let _ = frame(&ctx, app, Vec::new());
    });
    let warmup_base = ctx.input(|input| input.time) + 1.0;
    for step in 1..=6 {
        let _ = frame_at(&ctx, &mut app, Vec::new(), Some(warmup_base + f64::from(step) * 0.5));
    }
    (temp, ctx, app, ids)
}

#[test]
fn six_panels_with_five_pictures_each_match_idle_and_measure_scroll_cost() {
    let work_dir = TempDir::new().expect("work_dir");
    for p in 0_u8..6 {
        for i in 0_u8..5 {
            let name = format!("p{p}-img{i}.png");
            fs::write(
                work_dir.path().join(&name),
                make_png(320, 180, [40 + p * 30, 100 + i * 25, 190, 255]),
            )
            .expect("write png");
        }
    }

    let (_t_yes, ctx_yes, mut app_yes, ids_yes) = build_six_panel_board(work_dir.path(), true);

    let snapshot_panel_counters = |app: &HorizonApp| -> Vec<(u64, u64, u64, u64)> {
        ids_yes
            .iter()
            .map(|id| {
                let panel_cache = app
                    .panel_render_caches
                    .conversation_image_caches
                    .get(id)
                    .expect("cache");
                let stats = panel_cache.cache().stats();
                (
                    panel_cache.total_repaint_requests(),
                    stats.uploads,
                    stats.decode_requests,
                    stats.header_probes,
                )
            })
            .collect()
    };

    let counters_before = snapshot_panel_counters(&app_yes);

    // Step the harness clock deterministically across 60 idle frames spanning 10 s.
    // The real invariant is that the picture cache and image worker cause zero
    // repaint requests, zero uploads, zero probes, and zero decodes once settled.
    let idle_steps = 60_u16;
    let idle_base = ctx_yes.input(|input| input.time) + 1.0;
    for step in 0..idle_steps {
        app_yes.frame_stats = FrameStats::default();
        let t = idle_base + f64::from(step) * (10.0 / f64::from(idle_steps));
        let _ = frame_at(&ctx_yes, &mut app_yes, Vec::new(), Some(t));
    }

    let counters_after = snapshot_panel_counters(&app_yes);
    assert_eq!(
        counters_after, counters_before,
        "settled 6x5 picture panels must emit zero picture-driven repaint requests, uploads, decodes, or probes during idle"
    );
    for id in &ids_yes {
        let cache = app_yes
            .panel_render_caches
            .conversation_image_caches
            .get(id)
            .expect("cache")
            .cache();
        assert_eq!(cache.in_flight_count(), 0);
    }

    // Measure scroll frame cost as best of 3 samples with a generous guard.
    let iterations = 60_u16;
    let mut best_avg_scroll_ms = f64::INFINITY;
    let scroll_base = ctx_yes.input(|input| input.time) + 1.0;
    for sample in 0..3_u16 {
        let start = Instant::now();
        for step in 0..iterations {
            let offset = f32::from(step % 20) * 24.0;
            for &id in &ids_yes {
                if let Some(view) = app_yes.panel_render_caches.conversation_views.get_mut(&id) {
                    view.set_scroll_offset_y(offset);
                }
            }
            let t = scroll_base + f64::from(sample) * 5.0 + f64::from(step) * 0.016;
            let _ = frame_at(&ctx_yes, &mut app_yes, Vec::new(), Some(t));
        }
        let avg_ms = (start.elapsed().as_secs_f64() * 1000.0) / f64::from(iterations);
        best_avg_scroll_ms = best_avg_scroll_ms.min(avg_ms);
    }
    eprintln!("bench_6x5_panels: idle_picture_repaints=0 best_avg_scroll_ms={best_avg_scroll_ms:.3}");
    assert!(
        best_avg_scroll_ms < 250.0,
        "scrolling 6x5 picture panels exceeded generous frame guard: {best_avg_scroll_ms:.3} ms"
    );
}

fn count_thin_glyph_bars(output: &FullOutput) -> usize {
    fn walk(shape: &egui::Shape, count: &mut usize) {
        match shape {
            egui::Shape::Rect(rect_shape) => {
                let size = rect_shape.rect.size();
                // Thin-glyph reinforcement bars are flat (CornerRadius::ZERO),
                // narrow horizontal strokes (width 2..12 pt, height 0.8..3.0 pt).
                if rect_shape.corner_radius == egui::CornerRadius::ZERO
                    && rect_shape.stroke.width == 0.0
                    && size.x >= 2.0
                    && size.x <= 12.0
                    && size.y >= 0.8
                    && size.y <= 3.0
                {
                    *count += 1;
                }
            }
            egui::Shape::Vec(shapes) => {
                for inner in shapes {
                    walk(inner, count);
                }
            }
            _ => {}
        }
    }
    let mut count = 0;
    for clipped in &output.shapes {
        walk(&clipped.shape, &mut count);
    }
    count
}

#[test]
fn embed_file_names_keep_hyphens_and_reinforce_thin_glyphs_below_zoom_one() {
    let files_dir = TempDir::new().expect("tempdir");
    fs::write(
        files_dir.path().join("tide-curve.png"),
        make_png(640, 200, [48, 128, 210, 255]),
    )
    .expect("write png");

    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    app.initial_pan_done = true;

    let transcript = concat!(
        "\u{276f} Show the charts.\r\n\r\n",
        "\u{23fa} Project files:\r\n",
        "  ![Tide curve](tide-curve.png)\r\n",
        "  ![Missing chart](missing-chart.png)\r\n",
        "  ![Outside](../outside/refused-secret.png)\r\n",
        "  \u{203a} [pdf] harbour-notes.pdf (18 KB)\r\n",
    );
    let panel_id = add_agent_panel(
        &mut app,
        transcript.as_bytes(),
        Some(files_dir.path().to_path_buf()),
        [40.0, 40.0],
        [760.0, 860.0],
    );
    let _ = wait_for_conversation_doc(&ctx, &mut app, panel_id);
    let _ = wait_for_uploaded(&ctx, &mut app, panel_id, &AssetRef::new("tide-curve.png"));
    for failing_asset in ["missing-chart.png", "../outside/refused-secret.png"] {
        let embed =
            find_conversation_embed(&app, panel_id, &AssetRef::new(failing_asset)).expect("failing embed in doc");
        let (_, failure) =
            settle_failed_conversation_embed(&mut app, panel_id, &embed, None, |app| frame(&ctx, app, Vec::new()));
        assert!(
            matches!(
                failure,
                horizon_core::conversation_assets::ImageLoadFailure::Missing
                    | horizon_core::conversation_assets::ImageLoadFailure::Refused
            ),
            "{failing_asset} must settle to Missing or Refused, got {failure:?}"
        );
    }

    app.canvas_view.zoom = 1.0;
    let out_zoom_1 = frame(&ctx, &mut app, Vec::new());
    let texts_zoom_1: Vec<String> = collect_texts(&out_zoom_1).into_iter().map(|(t, _)| t).collect();
    for expected in [
        "tide-curve.png",
        "missing-chart.png",
        "refused-secret.png",
        "harbour-notes.pdf",
    ] {
        assert!(
            texts_zoom_1.iter().any(|t| t.contains(expected)),
            "zoom 1.0 must paint exact file name '{expected}'"
        );
    }
    let bars_zoom_1 = count_thin_glyph_bars(&out_zoom_1);
    assert_eq!(bars_zoom_1, 0, "zoom 1.0 must not emit thin-glyph reinforcement bars");

    app.canvas_view.zoom = 0.60;
    let out_zoom_60 = frame(&ctx, &mut app, Vec::new());
    let texts_zoom_60: Vec<String> = collect_texts(&out_zoom_60).into_iter().map(|(t, _)| t).collect();
    for expected in [
        "tide-curve.png",
        "missing-chart.png",
        "refused-secret.png",
        "harbour-notes.pdf",
    ] {
        assert!(
            texts_zoom_60.iter().any(|t| t.contains(expected)),
            "zoom 0.60 must paint exact file name '{expected}'"
        );
    }
    let bars_zoom_60 = count_thin_glyph_bars(&out_zoom_60);
    assert!(
        bars_zoom_60 >= 4,
        "zoom 0.60 must reinforce all four hyphen glyphs (got {bars_zoom_60})"
    );
}

#[test]
fn composer_attached_picture_submitted_shows_in_conversation() {
    let work_dir = TempDir::new().expect("work_dir");
    let attach_dir = TempDir::new().expect("attach_dir");
    let attached_png = attach_dir.path().join("attached-sketch.png");
    fs::write(&attached_png, make_png(220, 140, [64, 180, 130, 255])).expect("write attached png");

    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );

    // Start with a conversation that already references the picture outside `work_dir`
    // in a PERSON turn (so before the person attaches it through the composer, it is refused).
    let transcript = format!(
        "\u{276f} Check this picture \u{203a} [image] {} (1.4 KB)\r\n\r\n\u{23fa} Ready to inspect.\r\n",
        attached_png.display()
    );
    let panel_id = add_agent_panel(
        &mut app,
        transcript.as_bytes(),
        Some(work_dir.path().to_path_buf()),
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_conversation_doc(&ctx, &mut app, panel_id);

    // Attach the picture through main's composer drop path (off-UI-thread sizing).
    let dropped = [dropped_file(attached_png.clone())];
    assert!(
        app.deliver_files_to_conversation_composer(&ctx, panel_id, &dropped, true),
        "composer must accept dropped picture in conversation view"
    );
    let stage_deadline = Instant::now() + Duration::from_secs(3);
    loop {
        app.poll_composer_attachments();
        let staged = app
            .panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .is_some_and(|c| c.draft.attachments.len() == 1);
        if staged {
            break;
        }
        assert!(Instant::now() < stage_deadline, "timed out staging composer attachment");
        std::thread::sleep(Duration::from_millis(5));
    }

    // Submit the draft through the composer action executor.
    let attachments = app
        .panel_render_caches
        .conversation_composers
        .get_mut(&panel_id)
        .expect("composer")
        .draft
        .asset_refs();
    assert_eq!(attachments.len(), 1);
    app.execute_composer_actions(
        &ctx,
        panel_id,
        vec![ComposerAction::Submit {
            text: "Inspect attached picture".to_owned(),
            attachments,
        }],
        PanelAgentState::WaitingForInput,
    );

    // The panel's attached_files store must now contain the submitted picture, and
    // the conversation image cache must refresh roots and upload the picture.
    let panel = app.board.panel(panel_id).expect("panel");
    assert!(
        panel.attached_files().contains(&attached_png),
        "submitting a composer attachment must record it in panel.attached_files()"
    );
    let asset = AssetRef::new(attached_png.display().to_string());
    let _ = wait_for_uploaded(&ctx, &mut app, panel_id, &asset);
    let state = app
        .panel_render_caches
        .conversation_image_caches
        .get(&panel_id)
        .expect("image cache");
    assert!(
        state.cache().has_uploaded_texture(&asset),
        "picture attached and submitted through the composer must render in the conversation"
    );
}
