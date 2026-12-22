use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{Context, Id, Pos2, RawInput, Rect, Shape, Vec2, ViewportId};
use horizon_core::PanelId;
use horizon_core::sync::{
    FetchedPanelFile, PanelFileFetchError, SyncDeviceRole, SyncHomeConfig, SyncHomeService, SyncSubscriber,
    SyncSubscriberAuth, SyncSubscriberConfig,
};

use super::window::{CHROME_HEIGHT, WINDOW_ID};
use super::{
    FILE_LINK, FULL_ACCESS_ONLY, Failure, FileKind, HOME_OFFLINE, Preview, PreviewOrigin, PreviewState, ReadyFile,
    failure, prepare,
};
use crate::app::HorizonApp;
use crate::app::sync::file_upload::tests::{mirror_agent_panel, notice, stub_subscriber};
use crate::app::test_support::test_app;
use crate::screenshot::PrivatePngStore;
use crate::test_egui::DiscardTextures;

const HOME_IMAGE: &str = "/home/user/project/chart.png";
const SCREEN: Vec2 = Vec2::new(1_280.0, 820.0);

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("header");
        let pixels = vec![120; (width * height * 4) as usize];
        writer.write_image_data(&pixels).expect("pixels");
    }
    bytes
}

fn fetched(path: &str, media_type: &str, bytes: Vec<u8>) -> FetchedPanelFile {
    FetchedPanelFile {
        node_id: "home-dev".into(),
        panel_id: "p-agent".into(),
        path: path.into(),
        media_type: media_type.into(),
        bytes,
    }
}

fn screen(size: Vec2) -> RawInput {
    RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
        ..Default::default()
    }
}

/// Draw the preview window and return the text that it shows.
fn draw(app: &mut HorizonApp, ctx: &Context) -> Vec<String> {
    // The first frame of a new window only measures it.
    let mut sizing = ctx.run_ui(screen(SCREEN), |ui| app.render_home_file_preview(ui.ctx()));
    sizing.textures_delta.clear();
    let mut out = ctx.run_ui(screen(SCREEN), |ui| app.render_home_file_preview(ui.ctx()));
    let texts = out
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            Shape::Text(text) => Some(text.galley.text().to_string()),
            _ => None,
        })
        .collect();
    out.textures_delta.clear();
    texts
}

fn shows(texts: &[String], part: &str) -> bool {
    texts.iter().any(|text| text.contains(part))
}

fn state(app: &HorizonApp) -> Option<&PreviewState> {
    app.sync.file_opens.preview.as_ref().map(|preview| &preview.state)
}

/// Advance the preview until the fetch and the worker threads end.
fn settle(app: &mut HorizonApp, ctx: &Context) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.advance_mirror_file_opens(ctx);
        let waits = match state(app) {
            Some(PreviewState::Getting(_) | PreviewState::Preparing(_) | PreviewState::DecodingLocal { .. }) => true,
            Some(PreviewState::Ready(ready)) => ready.pending.is_some(),
            Some(PreviewState::Failed(_)) | None => false,
        };
        if !waits {
            return;
        }
        assert!(Instant::now() < deadline, "the preview did not settle");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn open_ready_preview(app: &mut HorizonApp, panel_id: PanelId, file: FetchedPanelFile) {
    let prepared = prepare(&app.sync.file_opens.files, file, "chart.png", 512).expect("prepared");
    let now = Instant::now();
    app.sync.file_opens.preview = Some(Preview {
        origin: PreviewOrigin::HomeFile,
        panel_id,
        name: "chart.png".into(),
        home_path: HOME_IMAGE.into(),
        state: PreviewState::Ready(Box::new(ReadyFile::new(prepared))),
        copied: false,
        viewport: ViewportId::ROOT,
        opened: now,
        drawn: now,
    });
}

fn test_downloads() -> Option<PathBuf> {
    let folder = std::env::temp_dir();
    folder
        .is_absolute()
        .then(|| folder.join(format!("horizon-preview-test-{}", std::process::id())))
}

#[test]
fn sync_file_open_on_an_offline_home_or_a_file_link_says_why_and_gets_nothing() {
    let (tmp, mut app) = test_app();
    let ctx = Context::default();

    // A panel that is not a mirror has no home: the click is not for this module.
    app.start_mirror_file_open(PanelId(7), HOME_IMAGE, ViewportId::ROOT);
    assert!(state(&app).is_none());
    assert_eq!(draw(&mut app, &ctx), Vec::<String>::new());

    app.sync.pub_sub.1 = Some(stub_subscriber(&tmp, SyncDeviceRole::Full));
    let mirror = mirror_agent_panel(&mut app, "studio");
    app.start_mirror_file_open(mirror, "file:///home/user/project/chart.png", ViewportId::ROOT);
    assert_eq!(notice(&app), Some(FILE_LINK));
    assert!(state(&app).is_none());

    app.start_mirror_file_open(mirror, HOME_IMAGE, ViewportId::ROOT);
    assert!(matches!(state(&app), Some(PreviewState::Failed(Failure::Other(text))) if text == HOME_OFFLINE));
    assert!(app.host_dialog_open(), "the window blocks the board under it");
    let texts = draw(&mut app, &ctx);
    for part in [
        "chart.png",
        "On the home · /home/user/project/chart.png",
        "The home did not send this file",
        HOME_OFFLINE,
        "Copy the home path",
        "Nothing was saved on this computer.",
    ] {
        assert!(shows(&texts, part), "{part}: {texts:?}");
    }
    assert!(!shows(&texts, "Save to Downloads"));
}

#[test]
fn sync_file_open_shows_the_refusal_of_a_live_home_in_the_window() {
    let (tmp, mut app) = test_app();
    let ctx = Context::default();
    let mut home_cfg = SyncHomeConfig::new(tmp.path().join("home"), "home-dev", "Home").with_port(0);
    (home_cfg.poll_interval, home_cfg.reconnect_min) = (Duration::from_millis(15), Duration::from_millis(40));
    let mut home = SyncHomeService::start(home_cfg).expect("home");
    let code = home.create_code(SyncDeviceRole::Full).expect("code");
    let mut cfg = SyncSubscriberConfig::new(
        &home.loopback_ws_url(),
        SyncSubscriberAuth::pairing_code(code.code()),
        tmp.path().join("away.sqlite"),
        "dev-away",
        "Away",
        SyncDeviceRole::Full,
    );
    (cfg.poll_interval, cfg.reconnect_min) = (Duration::from_millis(15), Duration::from_millis(40));
    let sub = SyncSubscriber::start(cfg).expect("subscriber");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !(sub.supports_panel_file_fetch() && home.is_online()) {
        assert!(
            Instant::now() < deadline,
            "the home did not come online with the fetch capability"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
    app.sync.pub_sub.1 = Some(sub);
    let mirror = mirror_agent_panel(&mut app, "home-dev");

    // The click of the terminal widget opens the window in its loading state.
    crate::terminal_widget::put_home_file_click_for_test(&ctx, mirror, HOME_IMAGE);
    app.advance_mirror_file_opens(&ctx);
    assert!(matches!(state(&app), Some(PreviewState::Getting(_))));
    let texts = draw(&mut app, &ctx);
    assert!(shows(&texts, "Getting the file from the home"), "{texts:?}");
    assert!(shows(&texts, "% of the file"), "{texts:?}");

    // Panel files are off on a new home: the home says so, and the window names the setting.
    settle(&mut app, &ctx);
    let texts = draw(&mut app, &ctx);
    assert!(shows(&texts, "sync.allow_panel_file_fetch"), "{texts:?}");
    assert!(shows(&texts, "Nothing was saved on this computer."));

    // A panel that closes while the file comes closes the window with it.
    app.start_mirror_file_open(mirror, HOME_IMAGE, ViewportId::ROOT);
    assert!(matches!(state(&app), Some(PreviewState::Getting(_))));
    app.board.close_panel(mirror);
    app.advance_mirror_file_opens(&ctx);
    assert!(state(&app).is_none());
    home.stop(Duration::from_secs(2));
}

#[test]
fn sync_file_open_names_the_rules_of_the_home_or_the_access_of_the_device() {
    let name = "chart.png";
    assert!(matches!(
        failure(name, &PanelFileFetchError::RoleDenied),
        Failure::Other(text) if text == FULL_ACCESS_ONLY
    ));
    assert!(matches!(failure(name, &PanelFileFetchError::Refused), Failure::Refused));

    let (_tmp, mut app) = test_app();
    let ctx = Context::default();
    let now = Instant::now();
    app.sync.file_opens.preview = Some(Preview {
        origin: PreviewOrigin::HomeFile,
        panel_id: PanelId(1),
        name: name.into(),
        home_path: HOME_IMAGE.into(),
        state: PreviewState::Failed(Failure::Refused),
        copied: false,
        viewport: ViewportId::ROOT,
        opened: now,
        drawn: now,
    });
    let texts = draw(&mut app, &ctx);
    for part in [
        "The home sends a file only when all of these are true:",
        "this panel showed the full path",
        "the file is a picture, PDF, or MP4/MOV video, 20 MB or smaller",
        "the file is in a folder that the home may send from",
    ] {
        assert!(shows(&texts, part), "{part}: {texts:?}");
    }
}

#[test]
fn sync_file_preview_shows_a_picture_and_saves_opens_and_copies_it() {
    static OPENED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());
    /// As the opener of the desktop, fail when the target is not there.
    fn record(path: &Path) -> std::io::Result<()> {
        std::fs::metadata(path)?;
        OPENED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(path.to_path_buf());
        Ok(())
    }
    fn no_program(_: &Path) -> std::io::Result<()> {
        Err(std::io::ErrorKind::NotFound.into())
    }
    let opened = || {
        OPENED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last()
            .cloned()
    };

    let (tmp, mut app) = test_app();
    let ctx = Context::default();
    app.sync.pub_sub.1 = Some(stub_subscriber(&tmp, SyncDeviceRole::Full));
    let downloads = test_downloads().expect("folder");
    let _ = std::fs::remove_dir_all(&downloads);
    (app.sync.file_opens.opener, app.sync.file_opens.downloads) = (record, test_downloads);
    let mirror = mirror_agent_panel(&mut app, "studio");
    let picture = png(64, 32);
    open_ready_preview(&mut app, mirror, fetched(HOME_IMAGE, "image/png", picture.clone()));

    let texts = draw(&mut app, &ctx);
    for part in [
        "PNG",
        "PNG picture · 64 × 32 · 1 kB · /home/user/project/chart.png",
        "Fit · 200 %",
        "Save to Downloads",
        "Open in the image viewer",
        "Copy the home path",
        "This copy is temporary. Horizon removes it when it closes.",
    ] {
        assert!(shows(&texts, part), "{part}: {texts:?}");
    }
    assert!(!shows(&texts, "Show in folder"));
    let Some(PreviewState::Ready(ready)) = state(&app) else {
        panic!("the preview is not ready");
    };
    assert!(ready.texture.is_some() && ready.picture.is_none());

    // Save: two saves of the same file give two files.
    for name in ["chart.png", "chart (1).png"] {
        let Some(Preview {
            state: PreviewState::Ready(ready),
            ..
        }) = &mut app.sync.file_opens.preview
        else {
            panic!("the preview is not ready");
        };
        ready.saved = None;
        ready.save_on_worker(&ctx, test_downloads, "chart.png");
        settle(&mut app, &ctx);
        assert_eq!(std::fs::read(downloads.join(name)).expect("saved file"), picture);
    }
    let texts = draw(&mut app, &ctx);
    for part in ["Saved", "Show in folder", "Saved as ", "chart (1).png"] {
        assert!(shows(&texts, part), "{part}: {texts:?}");
    }
    assert!(!shows(&texts, "Save to Downloads"));

    // Open gives the private copy to the desktop, and Show in folder gives the Downloads folder.
    let Some(Preview {
        state: PreviewState::Ready(ready),
        ..
    }) = &mut app.sync.file_opens.preview
    else {
        panic!("the preview is not ready");
    };
    let local = ready.local.clone();
    ready.open_on_worker(&ctx, record, local.clone(), "chart.png");
    settle(&mut app, &ctx);
    assert_eq!(opened(), Some(local.clone()));
    assert_eq!(std::fs::read(&local).expect("private copy"), picture);

    // A program that does not start gives its cause in the window and keeps the buttons.
    let Some(Preview {
        state: PreviewState::Ready(ready),
        ..
    }) = &mut app.sync.file_opens.preview
    else {
        panic!("the preview is not ready");
    };
    ready.open_on_worker(&ctx, no_program, local, "chart.png");
    settle(&mut app, &ctx);
    let texts = draw(&mut app, &ctx);
    assert!(shows(&texts, "This computer started no program to open chart.png."));
    assert!(shows(&texts, "Open in the image viewer"));
    let _ = std::fs::remove_dir_all(&downloads);
}

#[test]
fn sync_file_preview_keeps_the_file_private_and_shows_a_card_for_a_file_without_a_picture() {
    let files = PrivatePngStore::new("horizon-home-files-test-", 2);
    let hostile = fetched("/home/user/../.hidden name;rm -rf.desktop", "image/png", png(8, 8));
    let prepared = prepare(&files, hostile, "x", 512).expect("prepared");
    let name = prepared.local.file_name().expect("name").to_string_lossy().into_owned();
    assert!(name.starts_with("_hidden_name_rm_-rf-"), "{name}");
    assert_eq!(
        prepared.local.extension().and_then(|suffix| suffix.to_str()),
        Some("png")
    );
    assert!(
        prepared
            .picture
            .as_ref()
            .is_some_and(|picture| picture.file_size == [8, 8])
    );
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |path: &Path| std::fs::metadata(path).expect("metadata").permissions().mode() & 0o777;
        assert_eq!(mode(&prepared.local), 0o600);
        assert_eq!(mode(prepared.local.parent().expect("folder")), 0o700);
    }

    // The store keeps the newest files only.
    for _ in 0..2 {
        prepare(&files, fetched(HOME_IMAGE, "image/png", png(8, 8)), "x", 512).expect("prepared");
    }
    assert!(!prepared.local.exists());

    // A picture larger than the limit of the texture shows smaller; the file keeps its size.
    let large = prepare(&files, fetched(HOME_IMAGE, "image/png", png(64, 16)), "x", 32).expect("prepared");
    assert!(
        large
            .picture
            .is_some_and(|picture| (picture.file_size, picture.image.resolution()) == ([64, 16], [32, 8]))
    );

    let unknown = prepare(
        &files,
        fetched(HOME_IMAGE, "text/html", b"<html>".to_vec()),
        "chart.png",
        512,
    );
    assert!(unknown.is_err_and(|text| text.contains("could not keep")));

    // A PDF page or picture that could not be decoded still has a card and all file actions.
    let (_tmp, mut app) = test_app();
    let ctx = Context::default();
    for (media_type, bytes, kind, texts_wanted) in [
        (
            "application/pdf",
            b"%PDF-1.7\nsynthetic report".to_vec(),
            FileKind::Pdf,
            [
                "PDF document",
                "Horizon cannot show this page.",
                "Open in the PDF viewer",
            ],
        ),
        (
            "image/png",
            b"\x89PNG\r\n\x1a\nnot a picture".to_vec(),
            FileKind::Png,
            [
                "Picture without a preview",
                "Horizon cannot show this picture here.",
                "Open in the image viewer",
            ],
        ),
    ] {
        open_ready_preview(&mut app, PanelId(1), fetched(HOME_IMAGE, media_type, bytes));
        let Some(PreviewState::Ready(ready)) = state(&app) else {
            panic!("the preview is not ready");
        };
        assert!(ready.kind == kind && ready.picture.is_none());
        let texts = draw(&mut app, &ctx);
        for part in texts_wanted.into_iter().chain(["Save to Downloads"]) {
            assert!(shows(&texts, part), "{part}: {texts:?}");
        }
    }
}

fn window_rect(ctx: &Context) -> Rect {
    ctx.memory(|memory| memory.area_rect(Id::unique(WINDOW_ID)))
        .expect("the preview window")
}

#[test]
fn sync_file_preview_keeps_the_host_shape_on_the_first_frame_of_each_resize() {
    let (_tmp, mut app) = test_app();
    let ctx = Context::default();
    for [width, height] in [[64, 32], [742, 1210], [1000, 625], [2400, 1600]] {
        open_ready_preview(
            &mut app,
            PanelId(1),
            fetched(HOME_IMAGE, "image/png", png(width, height)),
        );
        draw(&mut app, &ctx);
        for size in [
            Vec2::new(5120.0, 2880.0),
            Vec2::new(800.0, 1280.0),
            Vec2::new(800.0, 600.0),
            Vec2::new(500.0, 420.0),
            SCREEN,
        ] {
            let frame = ctx
                .run_ui(screen(size), |ui| app.render_home_file_preview(ui.ctx()))
                .discard_textures();
            let window = window_rect(&ctx);
            assert!((window.size() - size * 0.9).length() < 1.0, "{size:?} {window:?}");
            assert!(
                (window.center().to_vec2() - size / 2.0).length() < 1.0,
                "{size:?} {window:?}"
            );
            assert_eq!(frame.platform_output.num_completed_passes, 1);
            let image = frame
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Mesh(m) if m.texture_id != egui::TextureId::default() => {
                        Some(s.shape.visual_bounding_rect())
                    }
                    _ => None,
                })
                .expect("picture");
            assert!(window.contains_rect(image), "{window:?} {image:?}");
            assert!(image.height() <= window.height() - CHROME_HEIGHT - 39.0);
            let aspect = f64::from(width) / f64::from(height);
            assert!((f64::from(image.aspect_ratio()) - aspect).abs() < 0.001, "{image:?}");
        }
    }
}

#[test]
fn sync_file_preview_reuses_the_texture_through_zoom_pan_and_reset_and_idles() {
    use egui::{Event, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, TouchPhase, pos2, vec2};

    let (_tmp, mut app) = test_app();
    let ctx = Context::default();
    open_ready_preview(&mut app, PanelId(1), fetched(HOME_IMAGE, "image/png", png(1000, 625)));
    app.sync.file_opens.preview.as_mut().expect("preview").opened -= Duration::from_secs(2);
    draw(&mut app, &ctx);
    let Some(PreviewState::Ready(ready)) = state(&app) else {
        panic!("ready")
    };
    let texture = ready.texture.as_ref().expect("texture").id();
    let mut frame = picture_frames(&ctx, &mut app, texture);
    let pointer = pos2(720.0, 445.0);
    let (fit, _) = frame(vec![Event::PointerMoved(pointer)]);
    let (zoomed, _) = frame(vec![Event::Zoom(2.0)]);
    let near = |a: Pos2, b: Pos2| (a - b).length() < 0.01;
    assert!(
        near(zoomed.min, pointer + 2.0 * (fit.min - pointer)),
        "{fit:?} {zoomed:?}"
    );
    let pan = vec2(15.25, -5.75);
    let wheel = |source, unit, delta| Event::MouseWheel {
        unit,
        source,
        delta,
        modifiers: Modifiers::NONE,
        phase: TouchPhase::Move,
    };
    let (panned, _) = frame(vec![wheel(MouseWheelSource::Trackpad, MouseWheelUnit::Point, pan)]);
    assert!(near(panned.min, zoomed.min + pan));
    let (inertia, _) = frame(vec![wheel(MouseWheelSource::Momentum, MouseWheelUnit::Point, pan)]);
    assert!(near(inertia.min, panned.min + pan));
    let (modified, _) = frame(vec![Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        source: MouseWheelSource::Trackpad,
        delta: vec2(0.0, 40.0),
        modifiers: Modifiers::CTRL,
        phase: TouchPhase::Move,
    }]);
    assert!(modified.width() > inertia.width());
    let click = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let end = pointer + pan;
    frame(vec![click(pointer, true)]);
    let tiny = vec2(1.0, -0.5);
    let (first_pixel, _) = frame(vec![Event::PointerMoved(pointer + tiny)]);
    assert!(near(first_pixel.min, modified.min + tiny));
    let (dragged, _) = frame(vec![Event::PointerMoved(end)]);
    assert!(near(dragged.min, modified.min + pan));
    frame(vec![click(end, false)]);
    for _ in 0..2 {
        frame(vec![click(end, true)]);
        frame(vec![click(end, false)]);
    }
    assert!(near(frame(vec![]).0.min, fit.min));
    let (first, _) = frame(vec![wheel(
        MouseWheelSource::Wheel,
        MouseWheelUnit::Line,
        vec2(0.0, 1.0),
    )]);
    assert!(first.width() > fit.width());
    let mut previous = first;
    for _ in 0..40 {
        let (next, _) = frame(vec![]);
        assert!(next.width() >= previous.width() - 0.01);
        previous = next;
    }
    assert!(previous.width() > first.width());
    assert!(frame(vec![]).1 > Duration::from_secs(1));

    ctx.all_styles_mut(|style| style.animation_time = 0.0);
    let (immediate, _) = frame(vec![wheel(
        MouseWheelSource::Unknown,
        MouseWheelUnit::Line,
        vec2(0.0, 1.0),
    )]);
    assert!(immediate.width() > previous.width());
    assert!(near(immediate.min, frame(vec![]).0.min));
}

fn picture_frames<'a>(
    ctx: &'a Context,
    app: &'a mut HorizonApp,
    texture: egui::TextureId,
) -> impl FnMut(Vec<egui::Event>) -> (Rect, Duration) + 'a {
    let mut time = 0.0;
    move |events| {
        time += 1.0 / 60.0;
        let mut out = ctx.run_ui(
            RawInput {
                events,
                time: Some(time),
                ..screen(SCREEN)
            },
            |ui| app.render_home_file_preview(ui.ctx()),
        );
        assert!(out.textures_delta.set.iter().all(|(id, _)| *id != texture));
        assert!(!out.textures_delta.free.contains(&texture));
        out.textures_delta.clear();
        let image = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Mesh(m) if m.texture_id == texture => Some(m),
                _ => None,
            })
            .expect("same texture");
        assert_eq!(image.vertices.len(), 4);
        let first = &image.vertices[0];
        let last = &image.vertices[3];
        let full = (last.pos - first.pos) / (last.uv - first.uv);
        let rect = Rect::from_min_size(first.pos - first.uv.to_vec2() * full, full);
        (rect, out.viewport_output[&ViewportId::ROOT].repaint_delay)
    }
}

fn local_shell_panel(app: &mut HorizonApp) -> PanelId {
    let ws = app
        .board
        .active_workspace
        .unwrap_or_else(|| app.board.create_workspace("local"));
    let terminal = horizon_core::Terminal::new_static(24, 80, 100, false, &[], false);
    let next_id = app.board.panels.iter().map(|p| p.id.0).max().unwrap_or(0) + 1;
    let panel_id = PanelId(next_id);
    let panel = horizon_core::Panel::from_content(
        panel_id,
        ws,
        horizon_core::PanelKind::Shell,
        horizon_core::PanelContent::Terminal(terminal),
    );
    app.board.panels.push(panel);
    app.board.workspace_mut(ws).expect("workspace").add_panel(panel_id);
    panel_id
}

#[test]
fn local_terminal_picture_click_reaches_ready_with_local_wording() {
    let (tmp, mut app) = test_app();
    let ctx = Context::default();
    let panel_id = local_shell_panel(&mut app);
    let png_path = tmp.path().join("chart.png");
    std::fs::write(&png_path, png(48, 24)).expect("write png");

    crate::terminal_widget::put_local_picture_click_for_test(&ctx, panel_id, &png_path.to_string_lossy());
    app.poll_sync(&ctx, false);
    assert!(
        app.home_file_preview_open(),
        "local click must open preview with sync off"
    );
    settle(&mut app, &ctx);

    assert_eq!(
        app.sync.file_opens.preview.as_ref().map(|p| p.origin),
        Some(PreviewOrigin::TerminalPath)
    );
    let Some(PreviewState::Ready(ready)) = state(&app) else {
        panic!("the local terminal picture preview is not ready");
    };
    assert_eq!(ready.picture_size, Some([48, 24]));

    let texts = draw(&mut app, &ctx);
    for part in ["PNG", "PNG picture · 48 × 24", "Open in the image viewer", "Copy path"] {
        assert!(shows(&texts, part), "{part}: {texts:?}");
    }
    for forbidden in [
        "Copy the home path",
        "Save to Downloads",
        "This copy is temporary",
        "On the home",
    ] {
        assert!(!shows(&texts, forbidden), "{forbidden}: {texts:?}");
    }
}

#[test]
fn local_terminal_picture_click_opens_a_relative_path_from_the_working_directory() {
    let (tmp, mut app) = test_app();
    let ctx = Context::default();
    let panel_id = local_shell_panel(&mut app);
    let working_directory = tmp.path().join("project");
    std::fs::create_dir(&working_directory).expect("working directory");
    std::fs::write(tmp.path().join("chart.png"), png(32, 16)).expect("write png");
    let panel = app.board.panel_mut(panel_id).expect("panel");
    panel.launch_cwd = Some(working_directory);

    let panel = app.board.panel(panel_id).expect("panel");
    crate::terminal_widget::open_terminal_target(&ctx, panel, "../chart.png");
    app.poll_sync(&ctx, false);
    settle(&mut app, &ctx);

    let preview = app.sync.file_opens.preview.as_ref().expect("preview");
    assert_eq!(preview.origin, PreviewOrigin::TerminalPath);
    assert_eq!(Path::new(&preview.home_path), tmp.path().join("chart.png"));
    let Some(PreviewState::Ready(ready)) = state(&app) else {
        panic!("the relative terminal picture preview is not ready");
    };
    assert_eq!(ready.picture_size, Some([32, 16]));
}

#[test]
fn local_terminal_picture_click_reports_missing_and_oversized_files() {
    use horizon_core::conversation_assets::MAX_CONVERSATION_ASSET_BYTES;

    let (tmp, mut app) = test_app();
    let ctx = Context::default();
    let panel_id = local_shell_panel(&mut app);

    let missing = tmp.path().join("missing.png");
    crate::terminal_widget::put_local_picture_click_for_test(&ctx, panel_id, &missing.to_string_lossy());
    app.advance_mirror_file_opens(&ctx);
    settle(&mut app, &ctx);
    assert!(matches!(
        state(&app),
        Some(PreviewState::Failed(Failure::Other(msg))) if msg.contains("could not find missing.png")
    ));
    let texts = draw(&mut app, &ctx);
    assert!(shows(&texts, "Horizon could not show this picture"), "{texts:?}");
    assert!(!shows(&texts, "The home did not send"), "{texts:?}");
    assert!(!shows(&texts, "On the home"), "{texts:?}");
    assert!(!shows(&texts, "Nothing was saved"), "{texts:?}");

    let oversized = tmp.path().join("huge.png");
    std::fs::File::create(&oversized)
        .expect("create oversized")
        .set_len(MAX_CONVERSATION_ASSET_BYTES + 1)
        .expect("set_len");
    crate::terminal_widget::put_local_picture_click_for_test(&ctx, panel_id, &oversized.to_string_lossy());
    app.advance_mirror_file_opens(&ctx);
    settle(&mut app, &ctx);
    assert!(matches!(
        state(&app),
        Some(PreviewState::Failed(Failure::Other(msg))) if msg.contains("larger than the preview limit")
    ));
}

#[cfg(unix)]
#[test]
fn local_terminal_picture_click_refuses_symlink_outside_parent() {
    let (tmp, mut app) = test_app();
    let ctx = Context::default();
    let panel_id = local_shell_panel(&mut app);

    let outside = tmp.path().join("outside");
    let inside = tmp.path().join("inside");
    std::fs::create_dir_all(&outside).expect("outside dir");
    std::fs::create_dir_all(&inside).expect("inside dir");
    let target = outside.join("secret.png");
    std::fs::write(&target, png(16, 16)).expect("write target png");
    let link = inside.join("escape.png");
    std::os::unix::fs::symlink(&target, &link).expect("symlink");

    crate::terminal_widget::put_local_picture_click_for_test(&ctx, panel_id, &link.to_string_lossy());
    app.advance_mirror_file_opens(&ctx);
    settle(&mut app, &ctx);
    assert!(matches!(
        state(&app),
        Some(PreviewState::Failed(Failure::Other(msg))) if msg.contains("cannot open escape.png for preview")
    ));
}

#[test]
fn sync_file_preview_handles_mp4_and_quicktime_video_cards() {
    let (_tmp, mut app) = test_app();
    let ctx = Context::default();
    let store = PrivatePngStore::new("horizon-video-test-", 4);

    for (path, media_type, bytes, expected_suffix, expected_kind, expected_title) in [
        (
            "/home/user/project/demo.mp4",
            "video/mp4",
            b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00isomiso2".to_vec(),
            ".mp4",
            FileKind::Mp4,
            "MP4 video",
        ),
        (
            "/home/user/project/capture.mov",
            "video/quicktime",
            b"\x00\x00\x00\x14ftypqt  \x00\x00\x02\x00qt  ".to_vec(),
            ".mov",
            FileKind::Mov,
            "QuickTime video",
        ),
    ] {
        let prepared = prepare(&store, fetched(path, media_type, bytes), "clip", 1024).expect("prepare video");
        assert_eq!(prepared.suffix, expected_suffix);
        assert!(prepared.kind == expected_kind);
        assert!(prepared.picture.is_none());
        let now = Instant::now();
        app.sync.file_opens.preview = Some(Preview {
            origin: PreviewOrigin::HomeFile,
            panel_id: PanelId(1),
            name: Path::new(path)
                .file_name()
                .expect("name")
                .to_string_lossy()
                .into_owned(),
            home_path: path.to_owned(),
            state: PreviewState::Ready(Box::new(ReadyFile::new(prepared))),
            copied: false,
            viewport: ViewportId::ROOT,
            opened: now,
            drawn: now,
        });
        let texts = draw(&mut app, &ctx);
        assert!(shows(&texts, expected_title), "{texts:?}");
        assert!(shows(&texts, "Open in the video player"), "{texts:?}");
    }
}
