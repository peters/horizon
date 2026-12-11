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
        "the file is a picture or a PDF, 20 MB or smaller",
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

    // A PDF and a picture that does not decode have no texture: the window shows a card and all buttons.
    let (_tmp, mut app) = test_app();
    let ctx = Context::default();
    for (media_type, bytes, kind, texts_wanted) in [
        (
            "application/pdf",
            b"%PDF-1.7\nsynthetic report".to_vec(),
            FileKind::Pdf,
            [
                "PDF document",
                "Horizon shows no preview of a PDF.",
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
fn sync_file_preview_window_follows_the_size_of_the_picture_and_stays_on_the_screen() {
    let (_tmp, mut app) = test_app();
    let ctx = Context::default();
    let near = |left: Vec2, right: Vec2| (left - right).length() < 1.0;

    // A small picture shows at two pixels for each pixel of the file in a window of the least size.
    open_ready_preview(&mut app, PanelId(1), fetched(HOME_IMAGE, "image/png", png(64, 32)));
    let texts = draw(&mut app, &ctx);
    assert!(shows(&texts, "Fit · 200 %"), "{texts:?}");
    let small = window_rect(&ctx);
    assert!(near(small.size(), Vec2::new(762.0, 340.0 + CHROME_HEIGHT)), "{small:?}");

    // A larger picture makes the window larger, and the window is at the centre in its first frame.
    open_ready_preview(&mut app, PanelId(1), fetched(HOME_IMAGE, "image/png", png(1_000, 625)));
    let mut out = ctx.run_ui(screen(SCREEN), |ui| app.render_home_file_preview(ui.ctx()));
    out.textures_delta.clear();
    let large = window_rect(&ctx);
    // The body is 90 % of the screen height without the chrome, and the picture fills it less the padding.
    let body_height = SCREEN.y * 0.9 - CHROME_HEIGHT;
    let picture_width = 1_000.0 * (body_height - 40.0) / 625.0;
    assert!(
        near(
            large.size(),
            Vec2::new(picture_width + 42.0, body_height + CHROME_HEIGHT)
        ),
        "{large:?}"
    );
    assert!(near(large.center().to_vec2(), SCREEN / 2.0), "{large:?}");
    let texts = draw(&mut app, &ctx);
    assert!(shows(&texts, "Fit · 85 %"), "{texts:?}");

    // On a large screen the same picture shows at two pixels for each pixel of the file.
    let five_k = Vec2::new(5_120.0, 2_880.0);
    for _ in 0..2 {
        let mut out = ctx.run_ui(screen(five_k), |ui| app.render_home_file_preview(ui.ctx()));
        out.textures_delta.clear();
    }
    let window = window_rect(&ctx);
    assert!(
        near(window.size(), Vec2::new(2_042.0, 1_290.0 + CHROME_HEIGHT)),
        "{window:?}"
    );
    assert!(near(window.center().to_vec2(), five_k / 2.0), "{window:?}");

    // A very large picture stays inside the screen.
    open_ready_preview(
        &mut app,
        PanelId(1),
        fetched(HOME_IMAGE, "image/png", png(2_400, 1_600)),
    );
    draw(&mut app, &ctx);
    let window = window_rect(&ctx);
    assert!(
        Rect::from_min_size(Pos2::ZERO, SCREEN).contains_rect(window),
        "{window:?}"
    );
}
