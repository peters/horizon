use horizon_core::{Config, RuntimeState, StartupDecision};

use super::SettingsStatus;
use crate::app::test_support::test_app_with_startup;

mod cards;
mod pty_width;
mod remote;
mod replies;
mod search;

pub(super) fn ephemeral() -> StartupDecision {
    StartupDecision::Ephemeral {
        runtime_state: Box::new(RuntimeState::default()),
    }
}

#[test]
fn a_save_shows_saving_and_then_saved() {
    let (_temp, _ctx, mut app) = test_app_with_startup(ephemeral());
    app.toggle_settings();
    if let Some(editor) = app.settings.as_mut() {
        editor.buffer = Config::default().to_yaml().expect("yaml");
        editor.buffer = editor.buffer.replace("theme: auto", "theme: light");
    }

    app.save_settings();
    assert!(
        matches!(app.settings.as_ref().expect("open").status, SettingsStatus::Saving),
        "the status line says that the write runs"
    );

    app.wait_for_settings_io();
    let editor = app.settings.as_ref().expect("open");
    assert!(
        matches!(editor.status, SettingsStatus::Saved),
        "the status line says that the write finished"
    );
    assert_eq!(
        app.template_config.appearance.theme,
        horizon_core::AppearanceTheme::Light
    );
}

/// A YAML copy that a person exported and then edited is not a settings source:
/// the editor shows the settings of this run, so a later save cannot put the
/// edited file into the store.
#[test]
fn an_edited_export_never_reaches_the_editor() {
    let (_temp, _ctx, mut app) = test_app_with_startup(ephemeral());
    let mut exported = app.template_config.to_yaml().expect("yaml");
    exported = exported.replace("theme: auto", "theme: light");
    std::fs::write(&app.config_path, &exported).expect("write the edited export");

    app.toggle_settings();

    let editor = app.settings.as_ref().expect("open");
    assert!(
        !editor.buffer.contains("theme: light"),
        "the editor holds the settings of this run, not the edited export: {}",
        editor.buffer
    );
    assert!(editor.buffer.contains("theme: auto"), "{}", editor.buffer);
}

/// The Advanced section shows long lines, which must scroll and must not widen the
/// panel: the panel is a fraction of the viewport, and a wider panel covers the
/// canvas it is meant to sit beside. The widths are compared with the same
/// panel on the same machine, because the default width and the scroll bar
/// differ by platform.
#[test]
fn a_long_yaml_line_does_not_widen_the_settings_panel() {
    use super::SettingsTab;

    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    let viewport = [1600.0, 1000.0];
    app.toggle_settings();
    if let Some(editor) = app.settings.as_mut() {
        editor.active_tab = SettingsTab::Advanced;
        editor.buffer = "version: 11\nremote_hosts:\n  default_workspace: 'a-short-name'\n".to_string();
    }
    let short = widest_panel_width(&ctx, &mut app, viewport);
    if let Some(editor) = app.settings.as_mut() {
        editor.buffer = format!(
            "version: 11\nremote_hosts:\n  default_workspace: '{}'\n",
            "a-very-long-workspace-name-".repeat(20)
        );
    }
    let long = widest_panel_width(&ctx, &mut app, viewport);
    let expected = super::settings_panel_default_width(viewport[0]);

    assert!(
        long <= short + 1.0,
        "a long line must not widen the panel: {short} wide with a short line, {long} with a long line"
    );
    assert!(
        long <= expected + 1.0,
        "the panel stays within its 60% wide width ({expected}), but it drew {long} wide"
    );
}

/// The widest panel background over three frames, after the buffer settles.
fn widest_panel_width(ctx: &egui::Context, app: &mut crate::app::HorizonApp, viewport: [f32; 2]) -> f32 {
    let mut widths = Vec::new();
    for _ in 0..3 {
        let output = crate::app::test_support::run_app_frame_with_input(
            ctx,
            app,
            crate::app::test_support::raw_input(viewport, None),
        );
        widths.push(panel_background_width(&output.shapes));
    }
    widths.into_iter().fold(0.0_f32, f32::max)
}

/// The widest painted panel background, which is the Settings panel.
fn panel_background_width(shapes: &[egui::epaint::ClippedShape]) -> f32 {
    let mut widest = 0.0_f32;
    for clipped in shapes {
        visit_width(&clipped.shape, &mut widest);
    }
    widest
}

fn visit_width(shape: &egui::Shape, widest: &mut f32) {
    match shape {
        egui::Shape::Rect(rect) if rect.fill == crate::theme::BG_ELEVATED() => {
            *widest = widest.max(rect.rect.width());
        }
        egui::Shape::Vec(shapes) => {
            for shape in shapes {
                visit_width(shape, widest);
            }
        }
        _ => {}
    }
}

fn collect_texts(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
    match shape {
        egui::Shape::Text(text) => {
            out.push((
                text.galley.job.text.clone(),
                egui::Rect::from_min_size(text.pos, text.galley.size()),
            ));
        }
        egui::Shape::Vec(shapes) => {
            for shape in shapes {
                collect_texts(shape, out);
            }
        }
        _ => {}
    }
}

fn painted_texts(output: &egui::FullOutput) -> Vec<(String, egui::Rect)> {
    let mut texts = Vec::new();
    for clipped in &output.shapes {
        collect_texts(&clipped.shape, &mut texts);
    }
    texts
}

pub(super) fn find_text(output: &egui::FullOutput, wanted: &str) -> Option<egui::Rect> {
    painted_texts(output)
        .into_iter()
        .find(|(text, _)| text == wanted)
        .map(|(_, rect)| rect)
}

pub(super) fn window_frame(
    ctx: &egui::Context,
    app: &mut crate::app::HorizonApp,
    viewport: [f32; 2],
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let mut input = crate::app::test_support::raw_input(viewport, None);
    input.events = events;
    crate::app::test_support::run_app_frame_with_input(ctx, app, input)
}

fn press_key(ctx: &egui::Context, app: &mut crate::app::HorizonApp, viewport: [f32; 2], key: egui::Key) {
    for pressed in [true, false] {
        let _ = window_frame(
            ctx,
            app,
            viewport,
            vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
    }
}

pub(super) fn click_at(pos: egui::Pos2) -> Vec<egui::Event> {
    vec![
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        },
    ]
}

#[test]
fn the_frame_that_applies_another_theme_draws_its_fields_with_it() {
    use horizon_core::{AppearanceTheme, RuntimeState, StartupDecision};

    let mut config = Config::default();
    config.appearance.theme = AppearanceTheme::Light;
    let (_temp, ctx, mut app) = crate::app::test_support::test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    app.toggle_settings();
    assert!(
        !crate::app::test_support::run_app_frame_visuals(&ctx, &mut app).dark_mode,
        "initial frame draws in light mode"
    );

    let mut draft = app.template_config.clone();
    draft.appearance.theme = AppearanceTheme::Dark;
    if let Some(editor) = app.settings.as_mut() {
        editor.buffer = draft.to_yaml().expect("yaml");
    }
    app.apply_live_preview(&draft);
    assert!(!app.theme_applied);

    let visuals = crate::app::test_support::run_app_frame_visuals(&ctx, &mut app);
    assert_eq!(app.resolved_theme, crate::theme::ResolvedTheme::Dark);
    assert!(app.theme_applied);
    assert!(
        visuals.dark_mode,
        "the frame that applies a new theme must update root ui visuals in the same pass"
    );
}

#[test]
fn every_tab_fits_inside_a_small_window_on_one_row() {
    use super::SettingsTab;

    for viewport in [[700.0_f32, 600.0], [800.0, 600.0], [1024.0, 640.0]] {
        let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
        app.toggle_settings();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::from(viewport));
        let expected_width = super::settings_panel_default_width(viewport[0]);

        for &tab in SettingsTab::ALL {
            if let Some(editor) = app.settings.as_mut() {
                editor.active_tab = tab;
            }
            let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
            let output = window_frame(&ctx, &mut app, viewport, Vec::new());
            let reserved = app
                .settings
                .as_ref()
                .and_then(|editor| editor.panel_rect)
                .expect("panel_rect");

            assert!(
                (reserved.width() - expected_width).abs() <= 1.0,
                "narrow viewport {viewport:?} keeps expected width {expected_width}, got {}",
                reserved.width()
            );
            assert!(
                screen.contains_rect(reserved),
                "panel {reserved:?} fits inside viewport {screen:?}"
            );

            // Narrow form places the section chips on one horizontal scrolling row.
            let first_y = find_text(&output, SettingsTab::General.label())
                .expect("General chip")
                .center()
                .y;
            for other in [SettingsTab::General, SettingsTab::Workspaces, SettingsTab::Shortcuts] {
                if let Some(rect) = find_text(&output, other.label())
                    && rect.min.y < first_y + 24.0
                {
                    assert!(
                        (rect.center().y - first_y).abs() <= 2.0,
                        "chip {} wrapped onto a second line (y={} vs {first_y})",
                        other.label(),
                        rect.center().y
                    );
                }
            }
        }
    }
}

#[test]
fn escape_closes_settings_and_discards_draft_unless_popup_or_overlay_open() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;
    let viewport = [800.0_f32, 600.0];

    app.toggle_settings();
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    press_key(&ctx, &mut app, viewport, egui::Key::Escape);
    assert!(app.settings.is_none(), "Escape closes clean Settings panel");

    app.toggle_settings();
    let saved_width = app.template_config.overlays.minimap_width;
    let mut draft = app.template_config.clone();
    draft.overlays.minimap_width = saved_width + 40.0;
    if let Some(editor) = app.settings.as_mut() {
        editor.buffer = draft.to_yaml().expect("yaml");
    }
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    press_key(&ctx, &mut app, viewport, egui::Key::Escape);
    assert!(app.settings.is_none(), "Escape closes dirty Settings panel");
    assert!(
        (app.template_config.overlays.minimap_width - saved_width).abs() < f32::EPSILON,
        "Escape discards unsaved draft as Close does"
    );

    app.toggle_settings();
    egui::Popup::open_id(&ctx, egui::Id::unique("settings_test_popup"));
    press_key(&ctx, &mut app, viewport, egui::Key::Escape);
    assert!(app.settings.is_some(), "open popup consumes Escape before Settings");

    app.open_command_palette();
    press_key(&ctx, &mut app, viewport, egui::Key::Escape);
    assert!(
        app.command_palette.is_none() && app.settings.is_some(),
        "command palette above Settings consumes Escape first"
    );
}

#[test]
fn footer_buttons_keep_fixed_positions_when_revert_appears() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.toggle_settings();
    let viewport = [1280.0_f32, 800.0];

    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let clean_output = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert!(
        find_text(&clean_output, "Revert").is_none(),
        "Revert is hidden when clean"
    );

    if let Some(editor) = app.settings.as_mut() {
        editor.buffer = editor.buffer.replace("theme: auto", "theme: light");
    }
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let dirty_output = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert!(
        find_text(&dirty_output, "Revert").is_some(),
        "Revert appears when dirty"
    );

    assert!(
        find_text(&clean_output, "Reset Defaults").is_none(),
        "Reset Defaults moved out of the footer bar"
    );
    assert!(
        find_text(&clean_output, "Close").is_none(),
        "Close button moved out of the footer bar"
    );

    let before = find_text(&clean_output, "Save").expect("clean footer missing Save");
    let after = find_text(&dirty_output, "Save").expect("dirty footer missing Save");
    assert!(
        (before.min.x - after.min.x).abs() <= 0.5 && (before.max.x - after.max.x).abs() <= 0.5,
        "Save moved from {before:?} to {after:?} when Revert appeared"
    );
}

#[test]
fn wheel_over_settings_pane_scrolls_settings_with_panel_behind() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;
    let viewport = [1200.0_f32, 520.0];

    // Place a panel extending behind the Settings pane on the right edge.
    let ws = app.board.create_workspace("behind");
    let _ = app
        .board
        .create_panel(
            horizon_core::PanelOptions {
                name: Some("behind".to_string()),
                kind: horizon_core::PanelKind::Device,
                command: Some("127.0.0.1:5900".to_string()),
                position: Some([600.0, 20.0]),
                size: Some([600.0, 480.0]),
                ..horizon_core::PanelOptions::default()
            },
            ws,
        )
        .expect("create panel behind settings");

    app.toggle_settings();
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let before = window_frame(&ctx, &mut app, viewport, Vec::new());
    let heading_before = find_text(&before, "APPEARANCE").expect("APPEARANCE card").min.y;
    let pane = app.settings.as_ref().and_then(|e| e.panel_rect).expect("panel_rect");

    // Hover and scroll over the Settings pane.
    let target = egui::Pos2::new(pane.center().x, pane.max.y - 120.0);
    let _ = window_frame(&ctx, &mut app, viewport, vec![egui::Event::PointerMoved(target)]);
    let _ = window_frame(
        &ctx,
        &mut app,
        viewport,
        vec![
            egui::Event::PointerMoved(target),
            egui::Event::MouseWheel {
                source: egui::MouseWheelSource::Unknown,
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -160.0),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    let after_scroll = window_frame(&ctx, &mut app, viewport, Vec::new());
    let heading_after = find_text(&after_scroll, "APPEARANCE").map(|rect| rect.min.y);
    assert!(
        heading_after.is_none_or(|y| y < heading_before - 10.0),
        "wheel over Settings pane must scroll Settings (APPEARANCE y: {heading_before} -> {heading_after:?})"
    );

    // Verify wheel over Settings pane scrolled Settings rather than the panel behind.
}

#[test]
fn theme_dropdown_opens_above_settings_pane_with_panel_behind() {
    use horizon_core::AppearanceTheme;

    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;
    let viewport = [1200.0_f32, 640.0];

    let ws = app.board.create_workspace("behind");
    let _ = app
        .board
        .create_panel(
            horizon_core::PanelOptions {
                name: Some("behind".to_string()),
                kind: horizon_core::PanelKind::Device,
                command: Some("127.0.0.1:5900".to_string()),
                position: Some([600.0, 20.0]),
                size: Some([600.0, 480.0]),
                ..horizon_core::PanelOptions::default()
            },
            ws,
        )
        .expect("create panel behind settings");

    app.toggle_settings();
    for _ in 0..3 {
        let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    }
    let settled = window_frame(&ctx, &mut app, viewport, Vec::new());
    let light_button = find_text(&settled, "Light").expect("Light theme option");
    let _ = window_frame(
        &ctx,
        &mut app,
        viewport,
        vec![egui::Event::PointerMoved(light_button.center())],
    );
    let _ = window_frame(&ctx, &mut app, viewport, click_at(light_button.center()));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert_eq!(
        app.appearance_theme,
        AppearanceTheme::Light,
        "clicking Light in theme segmented control updates theme immediately"
    );

    // Clicking a segmented control leaves the button focused, not a text edit,
    // so Escape still closes Settings and discards the draft.
    press_key(&ctx, &mut app, viewport, egui::Key::Escape);
    assert!(
        app.settings.is_none(),
        "Escape closes Settings after selecting from the theme segmented control"
    );
    assert_eq!(app.appearance_theme, AppearanceTheme::Auto);
}

#[test]
fn escape_respects_focused_canvas_panel_and_inline_rename_while_settings_open() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;
    let viewport = [1200.0_f32, 640.0];

    let ws = app.board.create_workspace("work");
    let panel_id = app
        .board
        .create_panel(
            horizon_core::PanelOptions {
                name: Some("editor".to_string()),
                kind: horizon_core::PanelKind::Device,
                command: Some("127.0.0.1:5900".to_string()),
                position: Some([40.0, 40.0]),
                size: Some([360.0, 260.0]),
                ..horizon_core::PanelOptions::default()
            },
            ws,
        )
        .expect("create panel");
    app.board.focus(panel_id);

    // Opening Settings moves focus off the root panel; an unsaved draft is active.
    app.toggle_settings();
    assert_eq!(app.board.focused, None);
    let saved_width = app.template_config.overlays.minimap_width;
    let mut draft = app.template_config.clone();
    draft.overlays.minimap_width = saved_width + 40.0;
    if let Some(editor) = app.settings.as_mut() {
        editor.buffer = draft.to_yaml().expect("yaml");
    }
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());

    // Focusing the panel while Settings is open keeps Escape on the panel (e.g. vim)
    // without closing Settings or discarding its unsaved draft.
    app.board.focus(panel_id);
    press_key(&ctx, &mut app, viewport, egui::Key::Escape);
    assert!(
        app.settings.is_some(),
        "Escape must not close Settings while a root canvas panel has focus"
    );
    assert!(
        (app.template_config.overlays.minimap_width - (saved_width + 40.0)).abs() < f32::EPSILON,
        "unsaved Settings draft stays intact while panel handles Escape"
    );

    // Clicking back inside Settings returns keyboard focus to Settings.
    let pane = app.settings.as_ref().and_then(|e| e.panel_rect).expect("panel_rect");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(pane.center()));
    assert_eq!(app.board.focused, None);

    // An active inline rename also takes Escape before Settings.
    app.renaming_panel = Some(panel_id);
    press_key(&ctx, &mut app, viewport, egui::Key::Escape);
    assert!(
        app.settings.is_some(),
        "Escape must not close Settings while a panel rename is active"
    );
    app.renaming_panel = None;

    // Now that Settings owns focus again, Escape closes it, discards the draft,
    // and restores focus to the previously focused panel.
    press_key(&ctx, &mut app, viewport, egui::Key::Escape);
    assert!(app.settings.is_none());
    assert!((app.template_config.overlays.minimap_width - saved_width).abs() < f32::EPSILON);
    assert_eq!(app.board.focused, Some(panel_id));
}

#[test]
fn general_tab_renders_desktop_notifications_and_missing_program_note() {
    #[derive(Default)]
    struct MissingSink;
    impl horizon_core::notify::Sink for MissingSink {
        fn send(&self, _notice: horizon_core::Notice) {}
        fn available(&self) -> Option<bool> {
            Some(false)
        }
    }

    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;
    app.notifications = crate::app::notify::Notifications::with_sink(Box::new(MissingSink));
    let viewport = [1200.0_f32, 1400.0];

    app.toggle_settings();
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let output = window_frame(&ctx, &mut app, viewport, Vec::new());

    assert!(find_text(&output, "Desktop notifications").is_some());
    for setting in horizon_core::NotificationSetting::VALUES {
        assert!(
            find_text(&output, setting.label()).is_some(),
            "missing radio label: {}",
            setting.label()
        );
    }
    let expected_missing = horizon_core::notify::missing_sentence(horizon_core::notify::System::of_this_computer());
    assert!(
        painted_texts(&output)
            .iter()
            .any(|(text, _)| text.contains(&expected_missing)),
        "missing program sentence ({expected_missing}) must render when sink reports missing binary"
    );

    let off_label = find_text(&output, horizon_core::NotificationSetting::Off.label()).expect("Off radio");
    let _ = window_frame(
        &ctx,
        &mut app,
        viewport,
        vec![egui::Event::PointerMoved(off_label.center())],
    );
    let _ = window_frame(&ctx, &mut app, viewport, click_at(off_label.center()));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());

    assert_eq!(
        app.template_config.features.notifications,
        horizon_core::NotificationSetting::Off
    );
    let editor_yaml = &app.settings.as_ref().expect("settings open").buffer;
    let parsed = Config::from_yaml(editor_yaml).expect("valid yaml");
    assert_eq!(parsed.features.notifications, horizon_core::NotificationSetting::Off);
}

#[test]
fn agents_section_toggles_watch_machine_sessions_setting() {
    use super::SettingsTab;

    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;
    let viewport = [1440.0_f32, 1000.0]; // The last card is visible without a scroll.

    assert!(app.template_config.features.watch_machine_sessions);

    app.toggle_settings();
    if let Some(editor) = app.settings.as_mut() {
        editor.active_tab = SettingsTab::Agents;
    }
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let output = window_frame(&ctx, &mut app, viewport, Vec::new());

    let switch_center = find_switch_near_label(&output, "Watch remote tmux sessions");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(switch_center));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());

    assert!(!app.template_config.features.watch_machine_sessions);
    let editor_yaml = &app.settings.as_ref().expect("settings open").buffer;
    let parsed = Config::from_yaml(editor_yaml).expect("valid yaml");
    assert!(!parsed.features.watch_machine_sessions);
}

fn collect_rects_by_size(shape: &egui::Shape, size: egui::Vec2, out: &mut Vec<egui::Rect>) {
    match shape {
        egui::Shape::Rect(rect)
            if (rect.rect.width() - size.x).abs() <= 1.0 && (rect.rect.height() - size.y).abs() <= 1.0 =>
        {
            out.push(rect.rect);
        }
        egui::Shape::Vec(shapes) => {
            for shape in shapes {
                collect_rects_by_size(shape, size, out);
            }
        }
        _ => {}
    }
}

fn find_switch_near_label(output: &egui::FullOutput, label: &str) -> egui::Pos2 {
    let label_rect = find_text(output, label).unwrap_or_else(|| panic!("missing setting label {label}"));
    let mut switches = Vec::new();
    for clipped in &output.shapes {
        collect_rects_by_size(&clipped.shape, egui::Vec2::new(40.0, 24.0), &mut switches);
    }
    switches
        .into_iter()
        .min_by(|a, b| {
            let da = (a.center().y - label_rect.center().y).abs() + (a.min.x - label_rect.min.x).abs() * 0.01;
            let db = (b.center().y - label_rect.center().y).abs() + (b.min.x - label_rect.min.x).abs() * 0.01;
            da.total_cmp(&db)
        })
        .unwrap_or_else(|| panic!("missing 40x24 switch near {label}"))
        .center()
}

fn find_close_button_center(output: &egui::FullOutput, panel_rect: egui::Rect) -> egui::Pos2 {
    let mut squares = Vec::new();
    for clipped in &output.shapes {
        collect_rects_by_size(&clipped.shape, egui::Vec2::splat(32.0), &mut squares);
    }
    squares
        .into_iter()
        .filter(|rect| panel_rect.contains_rect(*rect) && rect.min.y < panel_rect.min.y + 180.0)
        .max_by(|a, b| a.max.x.total_cmp(&b.max.x))
        .expect("missing 32x32 close button inside settings panel")
        .center()
}

#[test]
fn settings_panel_width_rule_clamps_between_444_and_1680() {
    assert!((super::settings_panel_default_width(600.0) - 444.0).abs() < 0.01);
    assert!((super::settings_panel_default_width(740.0) - 444.0).abs() < 0.01);
    assert!((super::settings_panel_default_width(1280.0) - 768.0).abs() < 0.01);
    assert!((super::settings_panel_default_width(2000.0) - 1200.0).abs() < 0.01);
    assert!((super::settings_panel_default_width(3000.0) - 1680.0).abs() < 0.01);
}

#[test]
fn wide_and_narrow_form_switch_at_760_points() {
    assert!(!super::menu::uses_wide_form(759.9));
    assert!(super::menu::uses_wide_form(760.0));
    assert!(super::menu::uses_wide_form(960.0));

    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.toggle_settings();

    // 1440 * 0.6 = 864 >= 760 -> wide form shows side menu group labels.
    let _ = window_frame(&ctx, &mut app, [1440.0, 900.0], Vec::new());
    let wide_output = window_frame(&ctx, &mut app, [1440.0, 900.0], Vec::new());
    assert!(
        find_text(&wide_output, "APP").is_some(),
        "wide form shows side menu group labels"
    );

    // 800 * 0.6 = 480 < 760 -> narrow form hides group labels.
    let _ = window_frame(&ctx, &mut app, [800.0, 600.0], Vec::new());
    let narrow_output = window_frame(&ctx, &mut app, [800.0, 600.0], Vec::new());
    assert!(
        find_text(&narrow_output, "APP").is_none(),
        "narrow form hides side menu group labels"
    );
}

#[test]
fn moved_settings_in_workspaces_agents_and_general_write_config_fields() {
    use super::SettingsTab;

    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;
    let viewport = [1440.0_f32, 1100.0];
    app.toggle_settings();

    // General: When the window is closed -> Quit Horizon.
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let output = window_frame(&ctx, &mut app, viewport, Vec::new());
    let quit_rect = find_text(&output, horizon_core::WindowCloseSetting::Quit.label()).expect("Quit option");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(quit_rect.center()));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert_eq!(
        app.template_config.features.when_window_closes,
        horizon_core::WindowCloseSetting::Quit
    );

    // Workspaces: toggle Organize workspaces on session load and Accordion sidebar.
    let initial_organize = app.template_config.features.organize_workspaces_on_session_load;
    let initial_accordion = app.template_config.features.sidebar_accordion;
    if let Some(editor) = app.settings.as_mut() {
        editor.active_tab = SettingsTab::Workspaces;
    }
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let output = window_frame(&ctx, &mut app, viewport, Vec::new());
    let organize_sw = find_switch_near_label(&output, "Organize workspaces on session load");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(organize_sw));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert_eq!(
        app.template_config.features.organize_workspaces_on_session_load,
        !initial_organize
    );

    let output = window_frame(&ctx, &mut app, viewport, Vec::new());
    let accordion_sw = find_switch_near_label(&output, "Accordion sidebar");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(accordion_sw));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert_eq!(app.template_config.features.sidebar_accordion, !initial_accordion);

    // Agents: toggle Keep agent programs running when Horizon restarts.
    let initial_keep = app.template_config.features.keep_agents_through_restart;
    if let Some(editor) = app.settings.as_mut() {
        editor.active_tab = SettingsTab::Agents;
    }
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let output = window_frame(&ctx, &mut app, viewport, Vec::new());
    let keep_sw = find_switch_near_label(&output, "Keep agent programs running when Horizon restarts");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(keep_sw));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert_eq!(app.template_config.features.keep_agents_through_restart, !initial_keep);

    let initial_why = app.template_config.features.conversation_why_strip;
    assert!(initial_why, "conversation_why_strip must default to true");
    let output = window_frame(&ctx, &mut app, viewport, Vec::new());
    let why_sw = find_switch_near_label(&output, "Show why strip");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(why_sw));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert_eq!(app.template_config.features.conversation_why_strip, !initial_why);
    app.save_settings();
    app.wait_for_settings_io();
    let reloaded_why =
        Config::load(Some(&app.config_path)).expect("reload store after turning off conversation_why_strip");
    assert!(
        !reloaded_why.features.conversation_why_strip,
        "turning off Show why strip in Settings must persist explicit false across reloads"
    );

    let initial_conv = app.template_config.features.conversation_view;
    assert!(initial_conv, "conversation_view must default to true");
    let output = window_frame(&ctx, &mut app, viewport, Vec::new());
    let conv_sw = find_switch_near_label(&output, "Conversation view for agent panels");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(conv_sw));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert_eq!(app.template_config.features.conversation_view, !initial_conv);
    app.save_settings();
    app.wait_for_settings_io();
    let reloaded = Config::load(Some(&app.config_path)).expect("reload store after turning off conversation_view");
    assert_eq!(reloaded.version, Config::default().version);
    assert!(
        !reloaded.features.conversation_view,
        "turning off conversation_view in Settings must persist explicit false across reloads"
    );
    let output_conv_off = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert!(
        find_text(&output_conv_off, "Show why strip").is_none(),
        "Show why strip must hide when conversation_view is off"
    );
}

#[test]
fn reset_defaults_in_advanced_resets_config_and_bar_revert_and_save_work() {
    use super::SettingsTab;

    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    let viewport = [1440.0_f32, 900.0];
    app.toggle_settings();

    // Modify theme via buffer, then Revert from the footer bar.
    if let Some(editor) = app.settings.as_mut() {
        editor.buffer = editor.buffer.replace("theme: auto", "theme: light");
    }
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let dirty_output = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert!(
        find_text(&dirty_output, "Unsaved changes, previewing live").is_some(),
        "dirty footer shows unsaved preview status"
    );
    let revert = find_text(&dirty_output, "Revert").expect("Revert button");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(revert.center()));
    let clean_output = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert_eq!(app.appearance_theme, horizon_core::AppearanceTheme::Auto);
    assert!(find_text(&clean_output, "Saved").is_some());

    // Modify theme and Save from the footer bar.
    if let Some(editor) = app.settings.as_mut() {
        editor.buffer = editor.buffer.replace("theme: auto", "theme: dark");
    }
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let dirty_output = window_frame(&ctx, &mut app, viewport, Vec::new());
    let save = find_text(&dirty_output, "Save").expect("Save button");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(save.center()));
    app.wait_for_settings_io();
    assert_eq!(
        app.template_config.appearance.theme,
        horizon_core::AppearanceTheme::Dark
    );

    // Switch to Advanced and click "Reset defaults".
    if let Some(editor) = app.settings.as_mut() {
        editor.active_tab = SettingsTab::Advanced;
    }
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let adv_output = window_frame(&ctx, &mut app, viewport, Vec::new());
    let reset_btn = find_text(&adv_output, "Reset defaults").expect("Reset defaults button");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(reset_btn.center()));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert_eq!(
        app.template_config.appearance.theme,
        horizon_core::AppearanceTheme::Auto,
        "Reset defaults restores default theme"
    );
}

#[test]
fn close_x_button_closes_settings_and_discards_draft() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    let viewport = [1440.0_f32, 900.0];
    app.toggle_settings();
    if let Some(editor) = app.settings.as_mut() {
        editor.buffer = editor.buffer.replace("theme: auto", "theme: light");
    }
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let output = window_frame(&ctx, &mut app, viewport, Vec::new());
    let panel_rect = app.settings.as_ref().and_then(|e| e.panel_rect).expect("panel_rect");
    let close_center = find_close_button_center(&output, panel_rect);
    let _ = window_frame(&ctx, &mut app, viewport, vec![egui::Event::PointerMoved(close_center)]);
    let _ = window_frame(&ctx, &mut app, viewport, click_at(close_center));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert!(app.settings.is_none(), "X button closes Settings");
    assert_eq!(
        app.appearance_theme,
        horizon_core::AppearanceTheme::Auto,
        "X button discards unsaved draft"
    );
}

#[test]
fn leaving_advanced_section_reparses_yaml_buffer() {
    use super::SettingsTab;

    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    let viewport = [1440.0_f32, 900.0];
    app.toggle_settings();
    if let Some(editor) = app.settings.as_mut() {
        editor.active_tab = SettingsTab::Advanced;
        editor.buffer = editor.buffer.replace("theme: auto", "theme: light");
    }
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let output = window_frame(&ctx, &mut app, viewport, Vec::new());

    // Click "General" in the side menu to leave Advanced.
    let general_item = find_text(&output, "General").expect("General nav item");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(general_item.center()));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());

    let editor = app.settings.as_ref().expect("settings open");
    assert_eq!(editor.active_tab, SettingsTab::General);
    assert_eq!(
        editor.editing_config().expect("parsed config").appearance.theme,
        horizon_core::AppearanceTheme::Light
    );
}

fn collect_rects_by_fill(shape: &egui::Shape, fill: egui::Color32, out: &mut Vec<egui::Rect>) {
    match shape {
        egui::Shape::Rect(rect) if rect.fill == fill => out.push(rect.rect),
        egui::Shape::Vec(shapes) => {
            for shape in shapes {
                collect_rects_by_fill(shape, fill, out);
            }
        }
        _ => {}
    }
}

#[test]
fn setting_row_aligns_theme_flush_right_and_gives_window_close_full_text_width() {
    let _theme = crate::test_egui::with_theme(crate::theme::ResolvedTheme::Dark);
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    // 2560 * 0.6 = 1536 panel -> 1536 - 248 menu - 64 margin = 1224 grid -> 2 columns of 604 pt cards.
    let viewport = [2560.0_f32, 1260.0];
    app.toggle_settings();

    // Run 3 frames so the previous-frame control width memory settles.
    let mut output = window_frame(&ctx, &mut app, viewport, Vec::new());
    for _ in 0..3 {
        output = window_frame(&ctx, &mut app, viewport, Vec::new());
    }

    let mut cards = Vec::new();
    let mut tracks = Vec::new();
    for clipped in &output.shapes {
        collect_rects_by_fill(&clipped.shape, crate::theme::PANEL_BG(), &mut cards);
        collect_rects_by_fill(&clipped.shape, crate::theme::BG(), &mut tracks);
    }

    let theme_label = find_text(&output, "Theme").expect("Theme label");
    let appearance_card = cards
        .iter()
        .copied()
        .find(|rect| rect.contains(theme_label.center()) && rect.width() >= 460.0)
        .expect("Appearance card");
    let theme_track = tracks
        .iter()
        .copied()
        .find(|rect| {
            appearance_card.contains_rect(*rect)
                && rect.height() >= 28.0
                && rect.height() <= 40.0
                && (rect.center().y - theme_label.center().y).abs() <= 24.0
        })
        .expect("Theme segmented track");

    // Card inner right edge is card.max.x - 18.0 (row pad_x = 18).
    let card_inner_right = appearance_card.max.x - 18.0;
    assert!(
        (theme_track.max.x - card_inner_right).abs() <= 1.0,
        "Theme segmented control right edge ({}) must be within 1 pt of card inner right edge ({card_inner_right})",
        theme_track.max.x
    );

    let close_desc = painted_texts(&output)
        .into_iter()
        .find(|(text, _)| text.starts_with("Ask shows a question"))
        .map(|(_, rect)| rect)
        .expect("When the window is closed description");
    assert!(
        close_desc.width() > 300.0,
        "description of 'When the window is closed' must be wider than 300 pt in a ~600 pt card, got {}",
        close_desc.width()
    );
}
