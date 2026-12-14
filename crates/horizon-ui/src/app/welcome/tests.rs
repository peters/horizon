//! The first start page: its rule, its four tiles, its cache, and the action
//! that each tile starts.

use std::time::Instant;

use egui::Context;
use horizon_core::{PanelKind, PanelResume, PresetConfig};

use super::{
    HEADING, LEAD, PAGE_PAD_TOP, SHORTCUTS_LEAD, TILE_INNER_GAP, TILE_PAD, TILE_RADIUS, WelcomeTile, page_top,
    welcome_page_shows,
};
use crate::app::test_support::{run_app_frame, test_app};
use crate::dir_picker::{DirPicker, DirPickerAction, DirPickerPurpose};
use crate::test_egui::DiscardTextures;
use crate::typeface::Weight;

mod drawings;
mod home;
mod rows;
mod scroll;
mod wheel;

pub(super) fn tiles_app() -> (tempfile::TempDir, crate::app::HorizonApp) {
    test_app()
}

pub(super) fn frame_shapes(ctx: &Context, app: &mut crate::app::HorizonApp) -> Vec<egui::epaint::ClippedShape> {
    frame_shapes_at(ctx, app, [1200.0, 900.0])
}

pub(super) fn frame_shapes_at(
    ctx: &Context,
    app: &mut crate::app::HorizonApp,
    size: [f32; 2],
) -> Vec<egui::epaint::ClippedShape> {
    let _ = frame_texts_at(ctx, app, size);
    let output = ctx.run_ui(crate::app::test_support::raw_input(size, None), |ui| {
        app.render_welcome_page(ui.ctx());
    });
    let output: egui::FullOutput = output.discard_textures();
    output.shapes
}

pub(super) fn tile_rects(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Rect> {
    fn walk(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Rect(rect) if rect.corner_radius == egui::CornerRadius::same(TILE_RADIUS) => {
                if !out.contains(&rect.rect) {
                    out.push(rect.rect);
                }
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    walk(shape, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for clipped in shapes {
        walk(&clipped.shape, &mut out);
    }
    out
}

pub(super) fn frame_with(
    ctx: &Context,
    app: &mut crate::app::HorizonApp,
    size: [f32; 2],
    events: Vec<egui::Event>,
) -> Vec<egui::epaint::ClippedShape> {
    let mut input = crate::app::test_support::raw_input(size, None);
    input.events = events;
    let output = ctx.run_ui(input, |ui| app.render_welcome_page(ui.ctx()));
    let output: egui::FullOutput = output.discard_textures();
    output.shapes
}

pub(super) fn key_press(key: egui::Key, pressed: bool) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

pub(super) struct AppWindow {
    ctx: Context,
    app: crate::app::HorizonApp,
    size: [f32; 2],
    time: f64,
    _temp: tempfile::TempDir,
}

impl AppWindow {
    pub(super) fn new(size: [f32; 2]) -> Self {
        Self::with_state(size, |_| {})
    }

    pub(super) fn with_state(size: [f32; 2], setup: impl FnOnce(&mut crate::app::HorizonApp)) -> Self {
        let (temp, ctx, mut app) =
            crate::app::test_support::test_app_with_startup(horizon_core::StartupDecision::Ephemeral {
                runtime_state: Box::new(horizon_core::RuntimeState::default()),
            });
        app.theme_applied = true;
        app.initial_pan_done = true;
        app.root_viewport_stabilizer = None;
        app.pan_target = None;
        setup(&mut app);
        let mut window = Self {
            ctx,
            app,
            size,
            time: 1.0,
            _temp: temp,
        };
        for _ in 0..3 {
            let _ = window.frame(Vec::new());
        }
        window
    }

    pub(super) fn app(&self) -> &crate::app::HorizonApp {
        &self.app
    }

    pub(super) fn ctx(&self) -> &Context {
        &self.ctx
    }

    pub(super) fn frame(&mut self, events: Vec<egui::Event>) -> Vec<egui::epaint::ClippedShape> {
        self.time += 0.016;
        let pointer = self.app.canvas_rect(&self.ctx).center();
        let mut input = crate::app::test_support::raw_input(self.size, None);
        input.time = Some(self.time);
        input.events = std::iter::once(egui::Event::PointerMoved(pointer))
            .chain(events)
            .collect();
        let output = crate::app::test_support::run_app_frame_with_input(&self.ctx, &mut self.app, input);
        output.shapes
    }

    pub(super) fn frames_until(&mut self, what: &str, mut ready: impl FnMut(&crate::app::HorizonApp) -> bool) {
        let deadline = Instant::now() + std::time::Duration::from_secs(20);
        loop {
            let _ = self.frame(Vec::new());
            if ready(&self.app) {
                return;
            }
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

pub(super) fn text_box(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<egui::Rect> {
    text_shape(shapes, text).map(|(shape, _)| shape.galley.rect.translate(shape.pos.to_vec2()))
}

pub(super) fn painted_text_starting_with<'a>(
    shapes: &'a [egui::epaint::ClippedShape],
    starts: &str,
) -> Option<(&'a egui::epaint::TextShape, egui::Rect)> {
    fn walk<'a>(shape: &'a egui::Shape, starts: &str, out: &mut Option<(&'a egui::epaint::TextShape, egui::Rect)>) {
        match shape {
            egui::Shape::Text(text) if out.is_none() && text.galley.text().starts_with(starts) => {
                *out = Some((text, egui::Rect::from_min_size(text.pos, text.galley.size())));
            }
            egui::Shape::Vec(inner) => {
                for shape in inner {
                    walk(shape, starts, out);
                }
            }
            _ => {}
        }
    }
    let mut out = None;
    for clipped in shapes {
        walk(&clipped.shape, starts, &mut out);
        if out.is_some() {
            break;
        }
    }
    out
}

pub(super) fn block_rect(shapes: &[egui::epaint::ClippedShape]) -> egui::Rect {
    tile_rects(shapes)
        .into_iter()
        .reduce(egui::Rect::union)
        .expect("the page paints its tiles")
}

#[derive(Clone, Copy, Debug)]
pub(super) struct PaintedDrawing {
    pub band: egui::Rect,
    pub bounds: egui::Rect,
}

pub(super) fn painted_drawings(shapes: &[egui::epaint::ClippedShape]) -> Vec<PaintedDrawing> {
    fn walk(shape: &egui::Shape, out: &mut Vec<PaintedDrawing>) {
        if let egui::Shape::Vec(inner) = shape {
            let band = inner.iter().find_map(|shape| match shape {
                egui::Shape::Rect(rect) if rect.corner_radius == egui::CornerRadius::same(super::art::BAND_RADIUS) => {
                    Some(rect.rect)
                }
                _ => None,
            });
            if let Some(band) = band {
                let bounds = inner
                    .iter()
                    .map(egui::Shape::visual_bounding_rect)
                    .filter(|rect| rect.is_finite() && rect.is_positive())
                    .reduce(egui::Rect::union)
                    .unwrap_or(band);
                out.push(PaintedDrawing { band, bounds });
            }
        }
    }
    let mut out = Vec::new();
    for clipped in shapes {
        walk(&clipped.shape, &mut out);
    }
    out
}

fn frame_texts(ctx: &Context, app: &mut crate::app::HorizonApp) -> Vec<String> {
    frame_texts_at(ctx, app, [1200.0, 900.0])
}

fn frame_texts_at(ctx: &Context, app: &mut crate::app::HorizonApp, size: [f32; 2]) -> Vec<String> {
    let mut texts = Vec::new();
    for _ in 0..2 {
        texts.clear();
        let output = ctx.run_ui(crate::app::test_support::raw_input(size, None), |ui| {
            app.render_welcome_page(ui.ctx());
        });
        let output: egui::FullOutput = output.discard_textures();
        for clipped in &output.shapes {
            collect_texts(&clipped.shape, &mut texts);
        }
        if !texts.is_empty() {
            break;
        }
    }
    texts
}

fn collect_texts(shape: &egui::Shape, texts: &mut Vec<String>) {
    match shape {
        egui::Shape::Text(text) => texts.push(text.galley.text().to_owned()),
        egui::Shape::Vec(shapes) => {
            for shape in shapes {
                collect_texts(shape, texts);
            }
        }
        _ => {}
    }
}

fn walk_text<'a>(shape: &'a egui::Shape, text: &str, out: &mut Option<&'a egui::epaint::TextShape>) {
    match shape {
        egui::Shape::Text(shape) if shape.galley.text() == text => *out = Some(shape),
        egui::Shape::Vec(shapes) => {
            for shape in shapes {
                walk_text(shape, text, out);
            }
        }
        _ => {}
    }
}

pub(super) fn text_shape<'a>(
    shapes: &'a [egui::epaint::ClippedShape],
    text: &str,
) -> Option<(&'a egui::epaint::TextShape, egui::Rect)> {
    shapes.iter().find_map(|clipped| {
        let mut shape = None;
        walk_text(&clipped.shape, text, &mut shape);
        shape.map(|shape| (shape, clipped.clip_rect))
    })
}

#[test]
fn the_four_tiles_keep_their_gaps_and_one_height() {
    for width in [1_240.0, 1_300.0, 1_400.0] {
        let (_temp, mut app) = tiles_app();
        let ctx = Context::default();
        let shapes = frame_shapes_at(&ctx, &mut app, [width, 900.0]);

        let mut action_tops = Vec::new();
        for tile in WelcomeTile::ALL {
            let (title, _) = text_shape(&shapes, tile.title()).expect("the title of a tile is drawn");
            let (sentence, _) = text_shape(&shapes, tile.sentence()).expect("the sentence of a tile is drawn");
            let (action, _) = text_shape(&shapes, tile.action()).expect("the press of a tile is drawn");
            let title_bottom = title.pos.y + title.galley.size().y;
            let sentence_bottom = sentence.pos.y + sentence.galley.size().y;
            assert!(
                sentence.pos.y - title_bottom >= TILE_INNER_GAP - 0.5,
                "the title of {:?} keeps the inner gap above its sentence at {width}: {}",
                tile.title(),
                sentence.pos.y - title_bottom
            );
            assert!(
                action.pos.y - sentence_bottom >= TILE_INNER_GAP - 0.5,
                "the sentence of {:?} keeps the inner gap above its press at {width}",
                tile.title()
            );
            action_tops.push(action.pos.y);
        }

        let rects = tile_rects(&shapes);
        assert_eq!(rects.len(), WelcomeTile::ALL.len());
        let height = rects[0].height();
        for rect in &rects {
            assert!((rect.height() - height).abs() < 0.01);
        }
        for top in &action_tops {
            assert!((top - action_tops[0]).abs() < 0.01);
        }
    }
}

#[test]
fn a_still_page_measures_its_layout_once() {
    let (_temp, mut app) = tiles_app();
    let ctx = Context::default();

    for _ in 0..5 {
        let _ = frame_with(&ctx, &mut app, [1400.0, 900.0], Vec::new());
    }
    assert_eq!(app.welcome.layouts(), 1, "unchanged inputs reuse cached metrics");

    let _ = frame_with(&ctx, &mut app, [1000.0, 700.0], Vec::new());
    assert_eq!(app.welcome.layouts(), 2, "resizing re-measures once");

    let (bare_block, bare_pickup) = app.welcome_block_heights_for_test(&ctx);
    assert!(bare_pickup.abs() <= f32::EPSILON);
    app.session_pickup = crate::app::session_pickup::SessionPickup::with_list(horizon_core::PickupList::new(vec![
        horizon_core::PickupFolder {
            path: std::path::PathBuf::from("/tmp/repo"),
            name: "repo".to_string(),
            parent: "/tmp".to_string(),
            exists: true,
            rows: vec![horizon_core::PickupRow {
                kind: PanelKind::Claude,
                session_id: "00000000-0000-0000-0000-000000000001".to_string(),
                title: "Fix build".to_string(),
                last_active: "now".to_string(),
                state: horizon_core::PickupState::Ready,
            }],
        },
    ]));
    let (with_block, with_pickup) = app.welcome_block_heights_for_test(&ctx);
    assert!(with_pickup > 0.0);
    assert!(with_block > bare_block);
}

#[test]
fn the_block_of_the_page_is_centred_in_a_canvas_that_holds_it() {
    let block = 470.0;
    let centred = page_top(900.0, block);
    assert!((centred - (900.0 - block) * 0.5).abs() < 0.5);
    assert!(centred > f32::from(PAGE_PAD_TOP));

    let top = page_top(block + f32::from(PAGE_PAD_TOP) + 1.0, block);
    assert!((top - f32::from(PAGE_PAD_TOP)).abs() < 0.5);
}

#[test]
fn the_line_under_the_heading_is_centred_row_by_row() {
    let (_temp, mut app) = tiles_app();
    let ctx = Context::default();
    let shapes = frame_shapes(&ctx, &mut app);
    let (text, _) = text_shape(&shapes, LEAD).expect("the line under the heading is drawn");
    assert!(text.galley.rows.len() >= 2);
    let centre = app.canvas_rect(&ctx).center().x;
    for placed in &text.galley.rows {
        let row_centre = text.pos.x + placed.pos.x + placed.row.size.x * 0.5;
        assert!((row_centre - centre).abs() < 3.0);
    }
}

#[test]
fn the_title_of_every_tile_starts_at_the_left_edge_of_its_tile() {
    let (_temp, mut app) = tiles_app();
    let ctx = Context::default();
    let shapes = frame_shapes(&ctx, &mut app);
    for tile in WelcomeTile::ALL {
        let (title, _) = text_shape(&shapes, tile.title()).expect("the title of a tile is drawn");
        let (press, _) = text_shape(&shapes, tile.action()).expect("the press of a tile is drawn");
        for placed in &title.galley.rows {
            let row_left = title.pos.x + placed.pos.x;
            assert!((row_left - press.pos.x).abs() < 0.6);
        }
    }
}

#[test]
fn the_shortcut_line_is_drawn_whole_inside_the_canvas() {
    let (_temp, mut app) = tiles_app();
    let ctx = Context::default();
    let shapes = frame_shapes(&ctx, &mut app);
    let (text, clip) = text_shape(&shapes, SHORTCUTS_LEAD).expect("the shortcut line is drawn");
    let bottom = text.pos.y + text.galley.size().y;
    assert!(clip.max.y + 0.5 >= bottom);
    assert!(clip.max.y <= 900.0 + 0.5);
}

#[test]
fn the_page_shows_only_on_an_empty_board() {
    assert!(welcome_page_shows(0, 0, true));
    assert!(!welcome_page_shows(1, 0, true));
    assert!(!welcome_page_shows(1, 1, true));
    assert!(!welcome_page_shows(0, 0, false));
}

fn weight_of(shape: &egui::epaint::TextShape) -> Option<f32> {
    shape
        .galley
        .job
        .sections
        .first()
        .and_then(|section| section.format.coords.as_ref().first().map(|(_, value)| *value))
}

fn painted_weights(shapes: &[egui::epaint::ClippedShape], text: &str) -> Vec<Option<f32>> {
    fn walk(shape: &egui::Shape, text: &str, out: &mut Vec<Option<f32>>) {
        match shape {
            egui::Shape::Text(shape) if shape.galley.text() == text => out.push(weight_of(shape)),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    walk(shape, text, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for clipped in shapes {
        walk(&clipped.shape, text, &mut out);
    }
    out
}

#[test]
fn the_heading_is_painted_once_in_its_own_weight() {
    let (_temp, mut app) = tiles_app();
    let ctx = Context::default();
    let shapes = frame_shapes(&ctx, &mut app);

    let heading = painted_weights(&shapes, HEADING);
    assert_eq!(heading, vec![Some(Weight::Black.wght())]);
    let title = painted_weights(&shapes, WelcomeTile::ALL[0].title());
    assert_eq!(title, vec![Some(Weight::Bold.wght())]);
    let press = painted_weights(&shapes, WelcomeTile::ALL[0].action());
    assert_eq!(press, vec![Some(Weight::Semibold.wght())]);
}

#[test]
fn the_page_names_the_heading_the_line_and_the_four_tiles() {
    let (_temp, mut app) = tiles_app();
    let ctx = Context::default();
    let texts = frame_texts(&ctx, &mut app);

    assert!(texts.iter().any(|text| text == HEADING), "{texts:?}");
    assert!(texts.iter().any(|text| text == LEAD), "{texts:?}");
    assert!(texts.iter().any(|text| text == SHORTCUTS_LEAD), "{texts:?}");
    for tile in WelcomeTile::ALL {
        assert!(texts.iter().any(|text| text == tile.title()), "{texts:?}");
        assert!(texts.iter().any(|text| text == tile.sentence()), "{texts:?}");
        assert!(texts.iter().any(|text| text == tile.action()), "{texts:?}");
    }
}

#[test]
fn the_row_of_shortcuts_names_the_keys_of_this_computer() {
    let (_temp, mut app) = tiles_app();
    let ctx = Context::default();
    let texts = frame_texts(&ctx, &mut app);

    let primary = crate::app::util::primary_shortcut_label();
    for keys in [
        app.shortcuts.new_terminal.display_label(primary),
        app.shortcuts.command_palette.display_label(primary),
        app.shortcuts.open_remote_hosts.display_label(primary),
    ] {
        assert!(texts.iter().any(|text| text == &keys), "{texts:?}");
    }
}

#[test]
fn the_page_goes_away_as_soon_as_the_board_holds_a_workspace() {
    let (_temp, mut app) = tiles_app();
    let ctx = Context::default();
    assert!(!frame_texts(&ctx, &mut app).is_empty());

    let _ = app.board.create_workspace("Home");
    assert!(frame_texts(&ctx, &mut app).is_empty());
}

#[test]
fn the_first_tile_starts_a_panel_of_the_first_agent_that_this_computer_has() {
    let (temp, mut app) = tiles_app();
    let folder = programs_folder(&temp);
    install_program(&folder, "claude");
    app.presets = first_start_presets(&folder);
    let mut ctx = Context::default();
    ctx.enable_accesskit();

    assert!(press_tile(&mut ctx, &mut app, WelcomeTile::Agents));
    assert_eq!(asked_preset(&ctx, &mut app), "Claude Code");
    assert_eq!(
        app.dir_picker.as_ref().map(DirPicker::heading),
        Some("Select terminal directory")
    );
}

#[test]
fn the_first_tile_keeps_the_first_preset_and_says_so_when_no_agent_program_is_here() {
    let (temp, mut app) = tiles_app();
    let folder = programs_folder(&temp);
    app.presets = first_start_presets(&folder);
    let mut ctx = Context::default();
    ctx.enable_accesskit();

    assert!(press_tile(&mut ctx, &mut app, WelcomeTile::Agents));
    assert_eq!(asked_preset(&ctx, &mut app), "Shell");
    let notice = app.attention.active_notice(Instant::now()).unwrap_or_default();
    assert!(notice.contains("No agent program was found"), "{notice}");
    assert!(notice.contains("codex") && notice.contains("claude"), "{notice}");
    assert_eq!(
        app.dir_picker.as_ref().map(DirPicker::heading),
        Some("No matching agent · Choose a terminal folder")
    );
}

#[test]
fn the_first_tile_falls_back_to_shell_when_an_agent_preset_is_first_and_missing() {
    let (temp, mut app) = tiles_app();
    let folder = programs_folder(&temp);
    app.presets = vec![
        PresetConfig {
            name: "Claude Code".to_owned(),
            alias: None,
            kind: PanelKind::Claude,
            command: Some(folder.join("claude").display().to_string()),
            args: Vec::new(),
            resume: PanelResume::Fresh,
            ssh_connection: None,
        },
        PresetConfig {
            name: "Browser".to_owned(),
            alias: None,
            kind: PanelKind::Browser,
            command: None,
            args: Vec::new(),
            resume: PanelResume::Fresh,
            ssh_connection: None,
        },
        PresetConfig {
            name: "Shell".to_owned(),
            alias: None,
            kind: PanelKind::Shell,
            command: None,
            args: Vec::new(),
            resume: PanelResume::Fresh,
            ssh_connection: None,
        },
    ];
    let mut ctx = Context::default();
    ctx.enable_accesskit();

    assert!(press_tile(&mut ctx, &mut app, WelcomeTile::Agents));
    assert_eq!(asked_preset(&ctx, &mut app), "Shell");
    assert!(app.board.panels.is_empty());
    let notice = app.attention.active_notice(Instant::now()).unwrap_or_default();
    assert!(notice.contains("No agent program was found"), "{notice}");
    assert!(notice.contains("This is a terminal."), "{notice}");
    assert!(notice.contains("Install an agent here or use a home"), "{notice}");
}

#[test]
fn the_first_tile_creates_a_default_shell_panel_when_no_shell_preset_exists() {
    let (temp, mut app) = tiles_app();
    let folder = programs_folder(&temp);
    app.presets = vec![
        PresetConfig {
            name: "Claude Code".to_owned(),
            alias: None,
            kind: PanelKind::Claude,
            command: Some(folder.join("claude").display().to_string()),
            args: Vec::new(),
            resume: PanelResume::Fresh,
            ssh_connection: None,
        },
        PresetConfig {
            name: "Browser".to_owned(),
            alias: None,
            kind: PanelKind::Browser,
            command: None,
            args: Vec::new(),
            resume: PanelResume::Fresh,
            ssh_connection: None,
        },
    ];
    let mut ctx = Context::default();
    ctx.enable_accesskit();

    assert!(press_tile(&mut ctx, &mut app, WelcomeTile::Agents));
    let deadline = Instant::now() + std::time::Duration::from_secs(30);
    while app.board.panels.is_empty() {
        assert!(Instant::now() < deadline, "default shell panel never opened");
        std::thread::sleep(std::time::Duration::from_millis(5));
        run_app_frame(&ctx, &mut app);
    }
    assert_eq!(app.board.workspaces.len(), 1);
    assert_eq!(app.board.panels.len(), 1);
    assert_eq!(app.board.panels[0].kind, PanelKind::Shell);
    let panel_id = app.board.panels[0].id;
    app.close_panel(panel_id);
}

#[test]
fn the_line_of_settings_with_no_agent_preset_names_no_program() {
    let line = super::no_agent_program(&[]);
    assert!(line.contains("No preset in the settings"), "{line}");
    assert!(line.contains("Settings → Presets"), "{line}");
    assert!(!line.contains("()"), "{line}");
}

#[test]
fn the_folder_tile_opens_the_workspace_directory_picker() {
    let (temp, mut app) = tiles_app();
    if let Some(shell) = app.presets.iter_mut().find(|preset| preset.kind == PanelKind::Shell) {
        shell.command = Some("true".to_owned());
    }
    let repo = temp.path().join("my-service");
    std::fs::create_dir_all(&repo).expect("repo folder");
    let mut ctx = Context::default();
    ctx.enable_accesskit();

    assert!(press_tile(&mut ctx, &mut app, WelcomeTile::Folder));
    assert!(matches!(
        app.dir_picker.as_ref().and_then(|picker| picker.purpose()),
        Some(DirPickerPurpose::WorkspaceFolder)
    ));

    // Simulate confirming the chosen folder via the picker handler.
    app.dir_picker = None;
    let action = DirPickerAction::Selected(Some(repo.clone()), Box::new(DirPickerPurpose::WorkspaceFolder));
    if let DirPickerAction::Selected(path, purpose) = action {
        let workspace_id = app.create_workspace_visible(&ctx, &crate::app::session_pickup::folder_name(&repo));
        app.board.set_workspace_directory(workspace_id, path.as_deref());
        let _ = purpose;
    }
    assert_eq!(app.board.workspaces.len(), 1);
    assert_eq!(app.board.workspaces[0].name, "my-service");
    assert_eq!(app.board.workspaces[0].cwd.as_deref(), Some(repo.as_path()));
}

#[test]
fn the_keyboard_starts_the_machine_tile_that_it_reached() {
    let (_temp, mut app) = tiles_app();
    let ctx = Context::default();
    let _ = frame_with(&ctx, &mut app, [1200.0, 900.0], Vec::new());
    let _ = frame_with(&ctx, &mut app, [1200.0, 900.0], Vec::new());
    // The location and test buttons come before the four tiles.
    for _ in 0..5 {
        let _ = frame_with(&ctx, &mut app, [1200.0, 900.0], vec![key_press(egui::Key::Tab, true)]);
    }
    let _ = frame_with(&ctx, &mut app, [1200.0, 900.0], vec![key_press(egui::Key::Space, true)]);
    let _ = frame_with(
        &ctx,
        &mut app,
        [1200.0, 900.0],
        vec![key_press(egui::Key::Space, false)],
    );

    assert!(
        app.remote_hosts_overlay.is_some(),
        "Space activated the third tile, opening Remote Hosts"
    );
}

#[test]
fn test_link_is_reachable_above_the_actions_and_never_opens_a_panel() {
    let (_tmp, mut app) = tiles_app();
    app.template_config.sync.guided_setup = true;
    let mut ctx = Context::default();
    ctx.enable_accesskit();
    for size in [[1500.0, 900.0], [800.0, 600.0], [525.0, 750.0]] {
        let shapes = frame_shapes_at(&ctx, &mut app, size);
        let (location, _) = text_shape(&shapes, "Connect to a home").expect("home");
        let (tests, _) = text_shape(&shapes, "Test websites and apps").expect("tests");
        assert!(
            location.pos.x + location.galley.size().x < tests.pos.x
                || location.pos.y + location.galley.size().y < tests.pos.y
        );
        assert!(tests.pos.y + tests.galley.size().y < tile_rects(&shapes)[0].top());
    }
    assert!(press_named(&mut ctx, &mut app, "Test websites and apps"));
    assert_eq!(app.test_settings_target(), Some(true));
    assert!(app.board.workspaces.is_empty() && app.board.panels.is_empty());
}

#[test]
fn connect_is_above_the_actions_and_only_opens_the_form() {
    let (_temp, mut app) = tiles_app();
    app.template_config.sync.guided_setup = true;
    let mut ctx = Context::default();
    ctx.enable_accesskit();
    let mode = app.template_config.sync.mode;
    for size in [[1_500.0, 900.0], [800.0, 600.0]] {
        let shapes = frame_shapes_at(&ctx, &mut app, size);
        let (button, _) = text_shape(&shapes, "Connect to a home").expect("direct connection");
        let first = tile_rects(&shapes)[0];
        assert!(button.pos.y + button.galley.size().y < first.top());
        assert!(app.canvas_rect(&ctx).contains(button.pos));
    }
    assert!(press_named(&mut ctx, &mut app, "This computer. Connect to a home"));
    assert!(app.welcome_connect_form_is_open());
    assert_eq!(app.template_config.sync.mode, mode);
    assert!(app.board.workspaces.is_empty());
    assert!(app.template_config.sync.homes.is_empty());
    assert!(app.sync_home_snapshot_for_test().3.is_none());
}

#[test]
fn the_browser_tile_opens_a_browser_panel_in_a_workspace() {
    let (_temp, mut app) = tiles_app();
    let mut ctx = Context::default();
    ctx.enable_accesskit();

    assert!(press_tile(&mut ctx, &mut app, WelcomeTile::Browser));
    assert_eq!(app.board.workspaces.len(), 1);
    assert_eq!(app.board.panels.len(), 1);
    assert_eq!(app.board.panels[0].kind, PanelKind::Browser);
}

#[test]
fn the_home_card_renders_exact_copy_below_the_four_tiles_without_extra_layouts() {
    let (_temp, mut app) = tiles_app();
    let ctx = Context::default();
    let shapes = frame_shapes_at(&ctx, &mut app, [1400.0, 900.0]);
    let layouts_after_first = app.welcome.layouts();
    for _ in 0..4 {
        let _ = frame_with(&ctx, &mut app, [1400.0, 900.0], Vec::new());
    }
    assert_eq!(
        app.welcome.layouts(),
        layouts_after_first,
        "a still page with the home card does not re-measure"
    );

    assert_eq!(tile_rects(&shapes).len(), 4);
    assert_eq!(painted_drawings(&shapes).len(), 4);
    let tiles_bottom = block_rect(&shapes).max.y;
    let (title, _) = text_shape(&shapes, super::home_card::HOME_CARD_TITLE).expect("home card title");
    let (hint, _) = text_shape(&shapes, super::home_card::HOME_CARD_HINT).expect("home card hint");
    let (action, _) = text_shape(&shapes, super::home_card::HOME_CARD_ACTION_START).expect("home card action");
    let (shortcuts, _) = text_shape(&shapes, SHORTCUTS_LEAD).expect("shortcuts line");

    assert!(title.pos.y > tiles_bottom, "home card stands below the 4-tile grid");
    assert!(hint.pos.y > title.pos.y, "hint stands below title");
    assert!(action.pos.y < shortcuts.pos.y, "home card stands above shortcuts row");
}

#[test]
fn clicking_the_home_card_starts_local_home_and_reclicking_preserves_service_and_code() {
    let (_temp, mut app) = tiles_app();
    app.configure_fast_local_home_for_test();
    let mut ctx = Context::default();
    ctx.enable_accesskit();

    assert!(press_named(&mut ctx, &mut app, &super::home_card::spoken(false)));
    let (open, home_view, _, _, _) = app.sync_home_snapshot_for_test();
    assert!(open && home_view && app.is_local_home_active());

    let deadline = Instant::now() + std::time::Duration::from_secs(10);
    let (first_port, first_code, first_gen) = loop {
        run_app_frame(&ctx, &mut app);
        let (_, _, port, code, generation) = app.sync_home_snapshot_for_test();
        if let (Some(port), Some(code)) = (port, code) {
            break (port, code, generation);
        }
        assert!(Instant::now() < deadline, "local home never became ready");
        std::thread::sleep(std::time::Duration::from_millis(15));
    };

    let active_texts = frame_texts(&ctx, &mut app);
    assert!(
        active_texts
            .iter()
            .any(|t| t == super::home_card::HOME_CARD_ACTION_OPEN),
        "active home card should say Open home status: {active_texts:?}"
    );
    let layouts_while_active = app.welcome.layouts();
    for _ in 0..3 {
        let _ = frame_with(&ctx, &mut app, [1200.0, 900.0], Vec::new());
    }
    assert_eq!(app.welcome.layouts(), layouts_while_active);

    app.close_sync_popover_for_test();
    assert!(!app.sync_home_snapshot_for_test().0);

    assert!(press_named(&mut ctx, &mut app, &super::home_card::spoken(true)));
    let (open2, home_view2, port2, code2, gen2) = app.sync_home_snapshot_for_test();
    assert!(open2 && home_view2);
    assert_eq!(gen2, first_gen, "re-clicking must not restart the home service");
    assert_eq!(port2, Some(first_port));
    assert_eq!(code2, Some(first_code), "re-clicking must keep the active pairing code");

    app.shutdown_sync_for_test();
}

fn programs_folder(temp: &tempfile::TempDir) -> std::path::PathBuf {
    let folder = temp.path().join("bin");
    std::fs::create_dir_all(&folder).expect("the folder of the programs");
    folder
}

fn first_start_presets(folder: &std::path::Path) -> Vec<PresetConfig> {
    let preset = |name: &str, kind: PanelKind, program: Option<&str>| PresetConfig {
        name: name.to_owned(),
        alias: None,
        kind,
        command: program.map(|program| folder.join(program).display().to_string()),
        args: Vec::new(),
        resume: PanelResume::Fresh,
        ssh_connection: None,
    };
    vec![
        preset("Shell", PanelKind::Shell, None),
        preset("Codex", PanelKind::Codex, Some("codex")),
        preset("Claude Code", PanelKind::Claude, Some("claude")),
    ]
}

fn install_program(folder: &std::path::Path, program: &str) {
    let path = folder.join(program);
    std::fs::write(&path, "#!/bin/sh\nexit 0\n").expect("write program");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
}

fn asked_preset(ctx: &Context, app: &mut crate::app::HorizonApp) -> String {
    let deadline = Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let asked = app
            .dir_picker
            .as_ref()
            .and_then(|picker| picker.purpose())
            .and_then(|purpose| match purpose {
                DirPickerPurpose::AddPanel { preset, .. } => Some(preset.name.clone()),
                DirPickerPurpose::WorkspaceFolder
                | DirPickerPurpose::HomeWorkspace { .. }
                | DirPickerPurpose::NewWorkspace { .. } => None,
            });
        if let Some(name) = asked {
            return name;
        }
        assert!(
            Instant::now() < deadline,
            "the first tile asked nothing within the bound"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
        run_app_frame(ctx, app);
    }
}

fn press_tile(ctx: &mut Context, app: &mut crate::app::HorizonApp, tile: WelcomeTile) -> bool {
    press_named(ctx, app, &tile.spoken())
}

pub(super) fn press_named(ctx: &mut Context, app: &mut crate::app::HorizonApp, label: &str) -> bool {
    let frame = |app: &mut crate::app::HorizonApp, events: Vec<egui::Event>| {
        let mut input = crate::app::test_support::raw_input([1200.0, 900.0], None);
        input.events = events;
        ctx.run_ui(input, |ui| app.render_welcome_page(ui.ctx()))
            .discard_textures()
    };
    let mut position = None;
    for _ in 0..2 {
        let output = frame(app, Vec::new());
        if let Some(update) = output.platform_output.accesskit_update {
            position = update.nodes.iter().find_map(|(_, node)| {
                (node.label().or_else(|| node.value()) == Some(label))
                    .then(|| node.bounds())
                    .flatten()
            });
        }
    }
    let Some(bounds) = position else {
        return false;
    };
    #[allow(clippy::cast_possible_truncation)]
    let position = egui::Pos2::new(
        f64::midpoint(bounds.x0, bounds.x1) as f32,
        f64::midpoint(bounds.y0, bounds.y1) as f32,
    );
    let button = |pressed: bool| egui::Event::PointerButton {
        pos: position,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::default(),
    };
    let _ = frame(app, vec![egui::Event::PointerMoved(position)]);
    let _ = frame(app, vec![button(true)]);
    let _ = frame(app, vec![button(false)]);
    true
}

#[test]
fn clicking_the_home_card_on_connected_away_device_asks_confirmation_before_switching() {
    let (_tmp, mut app) = tiles_app();
    let mut ctx = Context::default();
    ctx.enable_accesskit();
    app.template_config.sync.guided_setup = true;
    app.template_config.sync.enabled = true;
    app.template_config
        .sync
        .upsert_home(horizon_core::sync::SavedHome {
            id: "studio-home".into(),
            name: "studio-home".into(),
            address: "100.64.0.10:8787".into(),
            role: horizon_core::sync::SyncRole::Full,
            paired_at_ms: 1_000,
            last_used_ms: 2_000,
        })
        .expect("save home");
    assert!(app.template_config.sync.select_active_home("studio-home", 3_000));
    assert_eq!(app.template_config.sync.mode, horizon_core::SyncMode::Away);

    assert!(press_named(&mut ctx, &mut app, "This computer. Choose a home"));
    assert!(app.sync_home_snapshot_for_test().0);
    assert!(!app.welcome_connect_form_is_open(), "use the saved home list");
    assert_eq!(app.template_config.sync.mode, horizon_core::SyncMode::Away);
    app.close_sync_popover_for_test();

    let spoken = super::home_card::spoken(false);
    assert!(press_named(&mut ctx, &mut app, &spoken));
    assert_eq!(
        app.template_config.sync.mode,
        horizon_core::SyncMode::Away,
        "must not switch away from connected remote home before user confirms"
    );
    let (popover_open, is_away_view, confirming) = app.sync_away_confirm_local_home_for_test();
    assert!(popover_open && is_away_view && confirming);
}
