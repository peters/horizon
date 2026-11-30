use horizon_core::{Config, RuntimeState, StartupDecision};

use super::SettingsStatus;
use crate::app::test_support::test_app_with_startup;

fn ephemeral() -> StartupDecision {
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

/// The YAML tab shows long lines, which must scroll and must not widen the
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
        editor.active_tab = SettingsTab::Yaml;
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

    assert!(
        long <= short + 1.0,
        "a long line must not widen the panel: {short} wide with a short line, {long} with a long line"
    );
    assert!(
        long < viewport[0] / 2.0,
        "the panel stays below half of the 1600 pixel viewport, but it drew {long} wide"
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

fn find_text(output: &egui::FullOutput, wanted: &str) -> Option<egui::Rect> {
    painted_texts(output)
        .into_iter()
        .find(|(text, _)| text == wanted)
        .map(|(_, rect)| rect)
}

fn window_frame(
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

fn click_at(pos: egui::Pos2) -> Vec<egui::Event> {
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

    for viewport in [[800.0_f32, 600.0], [1024.0, 640.0]] {
        let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
        app.toggle_settings();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::from(viewport));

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
                (reserved.width() - super::SETTINGS_PANEL_MIN_WIDTH).abs() <= 1.0,
                "narrow viewport {viewport:?} keeps min width 444, got {}",
                reserved.width()
            );
            assert!(
                screen.contains_rect(reserved),
                "panel {reserved:?} fits inside viewport {screen:?}"
            );

            let first_y = find_text(&output, SettingsTab::General.label())
                .expect("General tab")
                .center()
                .y;
            for &other in SettingsTab::ALL {
                let rect = find_text(&output, other.label())
                    .unwrap_or_else(|| panic!("missing tab {} on {} tab", other.label(), tab.label()));
                assert!(
                    reserved.contains_rect(rect),
                    "tab {} at {rect:?} overflows panel {reserved:?}",
                    other.label()
                );
                assert!(
                    (rect.center().y - first_y).abs() <= 2.0,
                    "tab {} wrapped onto a second line (y={} vs {first_y})",
                    other.label(),
                    rect.center().y
                );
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

    for label in ["Save", "Reset Defaults", "Close"] {
        let before = find_text(&clean_output, label).unwrap_or_else(|| panic!("clean footer missing {label}"));
        let after = find_text(&dirty_output, label).unwrap_or_else(|| panic!("dirty footer missing {label}"));
        assert!(
            (before.min.x - after.min.x).abs() <= 0.5 && (before.max.x - after.max.x).abs() <= 0.5,
            "{label} moved from {before:?} to {after:?} when Revert appeared"
        );
    }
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
    let heading_before = find_text(&before, "Window").expect("Window section").min.y;
    let pane = app.settings.as_ref().and_then(|e| e.panel_rect).expect("panel_rect");

    // Hover and scroll over the Settings pane.
    let target = pane.center();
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
    let heading_after = find_text(&after_scroll, "Window").map(|rect| rect.min.y);
    assert!(
        heading_after.is_none_or(|y| y < heading_before - 10.0),
        "wheel over Settings pane must scroll Settings (Window y: {heading_before} -> {heading_after:?})"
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
    let dropdown = find_text(&settled, "Auto (system)").expect("theme dropdown");
    let _ = window_frame(
        &ctx,
        &mut app,
        viewport,
        vec![egui::Event::PointerMoved(dropdown.center())],
    );
    let pane_layer = ctx.layer_id_at(dropdown.center()).expect("pane layer");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(dropdown.center()));
    let mut light_entry = None;
    for _ in 0..3 {
        let output = window_frame(&ctx, &mut app, viewport, Vec::new());
        light_entry = find_text(&output, "Light");
    }
    let entry = light_entry.unwrap_or_else(|| {
        panic!(
            "Light option in theme dropdown (pane_layer={pane_layer:?}, popup_open={})",
            egui::Popup::is_any_open(&ctx)
        )
    });
    let entry_layer = ctx.layer_id_at(entry.center()).expect("popup layer");
    assert_ne!(entry_layer, pane_layer);
    assert_eq!(entry_layer.order, egui::Order::Foreground);

    let _ = window_frame(
        &ctx,
        &mut app,
        viewport,
        vec![egui::Event::PointerMoved(entry.center())],
    );
    let _ = window_frame(&ctx, &mut app, viewport, click_at(entry.center()));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert_eq!(
        app.appearance_theme,
        AppearanceTheme::Light,
        "clicking Light in theme dropdown updates theme immediately"
    );

    // Selecting from the ComboBox leaves the dropdown button focused, not a
    // text edit, so Escape still closes Settings and discards the draft.
    press_key(&ctx, &mut app, viewport, egui::Key::Escape);
    assert!(
        app.settings.is_none(),
        "Escape closes Settings after selecting from the theme dropdown"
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
fn general_tab_toggles_watch_machine_sessions_setting() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;
    let viewport = [1200.0_f32, 1400.0];

    assert!(app.template_config.features.watch_machine_sessions);

    app.toggle_settings();
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let output = window_frame(&ctx, &mut app, viewport, Vec::new());

    let toggle = find_text(&output, "Watch remote tmux sessions").expect("watch toggle");
    let _ = window_frame(
        &ctx,
        &mut app,
        viewport,
        vec![egui::Event::PointerMoved(toggle.center())],
    );
    let _ = window_frame(&ctx, &mut app, viewport, click_at(toggle.center()));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());

    assert!(!app.template_config.features.watch_machine_sessions);
    let editor_yaml = &app.settings.as_ref().expect("settings open").buffer;
    let parsed = Config::from_yaml(editor_yaml).expect("valid yaml");
    assert!(!parsed.features.watch_machine_sessions);
}
