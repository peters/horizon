use horizon_core::{AppearanceTheme, Config};

use super::super::SettingsStatus;
use super::{ephemeral, find_text, window_frame};
use crate::app::test_support::test_app_with_startup;

const VIEWPORT: [f32; 2] = [1600.0, 1000.0];

fn yaml_with_theme(theme: &str) -> String {
    Config::default()
        .to_yaml()
        .expect("default config yaml")
        .replace("theme: auto", &format!("theme: {theme}"))
}

fn click_at(ctx: &egui::Context, app: &mut crate::app::HorizonApp, pos: egui::Pos2) -> egui::FullOutput {
    let _ = window_frame(
        ctx,
        app,
        VIEWPORT,
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    window_frame(
        ctx,
        app,
        VIEWPORT,
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    )
}

#[test]
fn stale_reply_after_newer_runtime_config_change_keeps_newer_config() {
    let (_temp, _ctx, mut app) = test_app_with_startup(ephemeral());
    let gate = app.use_gated_settings_io();

    assert!(app.persist_config_change("appearance.theme", |cfg| {
        cfg.appearance.theme = AppearanceTheme::Light;
    }));
    assert!(app.settings_io.is_busy());

    let mut newer = app.template_config.clone();
    newer.appearance.theme = AppearanceTheme::Dark;
    newer.shortcuts.toggle_conversation_view = "Ctrl+Shift+T".to_string();
    app.apply_runtime_config(&newer);

    gate.step();
    assert!(app.take_settings_reply());
    assert!(!app.settings_io.is_busy());

    assert_eq!(app.template_config.appearance.theme, AppearanceTheme::Dark);
    assert_eq!(app.template_config.shortcuts.toggle_conversation_view, "Ctrl+Shift+T");
    assert!(app.shortcuts.toggle_conversation_view.is_some());
}

#[test]
fn editor_save_with_live_preview_frames_completes_and_reenables_save_button() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    let gate = app.use_gated_settings_io();

    app.toggle_settings();
    let _ = window_frame(&ctx, &mut app, VIEWPORT, Vec::new());

    if let Some(editor) = app.settings.as_mut() {
        editor.buffer = yaml_with_theme("light");
    }
    let preview_out = window_frame(&ctx, &mut app, VIEWPORT, Vec::new());
    assert_eq!(app.template_config.appearance.theme, AppearanceTheme::Light);
    assert!(find_text(&preview_out, "Unsaved changes, previewing live").is_some());

    let save_rect = find_text(&preview_out, "Save").expect("Save button painted");
    let _ = click_at(&ctx, &mut app, save_rect.center());
    assert!(matches!(
        app.settings.as_ref().expect("open").status,
        SettingsStatus::Saving
    ));

    // Render multiple frames while the save is still in flight on the worker.
    // Per-frame live preview with an unchanged config must not invalidate the save reply.
    for _ in 0..3 {
        let out = window_frame(&ctx, &mut app, VIEWPORT, Vec::new());
        assert!(find_text(&out, "Saving").is_some());
    }
    assert!(matches!(
        app.settings.as_ref().expect("open").status,
        SettingsStatus::Saving
    ));

    gate.step();
    let saved_out = window_frame(&ctx, &mut app, VIEWPORT, Vec::new());
    let editor = app.settings.as_ref().expect("open");
    assert!(
        matches!(editor.status, SettingsStatus::Saved),
        "status must leave Saving after the save reply arrives"
    );
    assert!(editor.original.contains("theme: light"));
    assert_eq!(editor.buffer, editor.original);
    assert!(find_text(&saved_out, "Saved").is_some());
    assert_eq!(app.template_config.appearance.theme, AppearanceTheme::Light);

    let stored = Config::load(Some(&app.config_path)).expect("load saved store");
    assert_eq!(stored.appearance.theme, AppearanceTheme::Light);

    // Edit again and click Save through the rendered UI to confirm Save is enabled again.
    if let Some(editor) = app.settings.as_mut() {
        editor.buffer = yaml_with_theme("dark");
    }
    let second_preview = window_frame(&ctx, &mut app, VIEWPORT, Vec::new());
    let save_rect = find_text(&second_preview, "Save").expect("Save button painted");
    let _ = click_at(&ctx, &mut app, save_rect.center());
    assert!(matches!(
        app.settings.as_ref().expect("open").status,
        SettingsStatus::Saving
    ));

    gate.step();
    let _ = window_frame(&ctx, &mut app, VIEWPORT, Vec::new());
    let editor = app.settings.as_ref().expect("open");
    assert!(matches!(editor.status, SettingsStatus::Saved));
    assert!(editor.original.contains("theme: dark"));
    assert_eq!(app.template_config.appearance.theme, AppearanceTheme::Dark);
}

#[test]
fn reload_applies_disk_change_and_ignores_stale_reload() {
    let (_temp, _ctx, mut app) = test_app_with_startup(ephemeral());
    let gate = app.use_gated_settings_io();

    let mut on_disk = Config::default();
    on_disk.appearance.theme = AppearanceTheme::Light;
    Config::save(&app.config_path, &on_disk).expect("write store");

    let req1 = app.settings_io.reload(app.config_path.clone());
    app.pending_reload_request = Some(req1);
    gate.step();
    assert!(app.take_settings_reply());
    assert!(app.pending_reload_request.is_none());
    assert_eq!(app.template_config.appearance.theme, AppearanceTheme::Light);

    // Queue a second reload, then mutate runtime config before the reload replies.
    on_disk.appearance.theme = AppearanceTheme::Dark;
    Config::save(&app.config_path, &on_disk).expect("write updated store");
    let req2 = app.settings_io.reload(app.config_path.clone());
    app.pending_reload_request = Some(req2);

    let mut newer = app.template_config.clone();
    newer.appearance.theme = AppearanceTheme::Auto;
    newer.shortcuts.toggle_conversation_view = "Ctrl+Shift+T".to_string();
    app.apply_runtime_config(&newer);

    gate.step();
    assert!(app.take_settings_reply());
    assert!(
        app.pending_reload_request.is_none(),
        "stale reload still clears its pending request id"
    );
    assert_eq!(app.template_config.appearance.theme, AppearanceTheme::Auto);
    assert_eq!(app.template_config.shortcuts.toggle_conversation_view, "Ctrl+Shift+T");
}

#[test]
fn persist_config_change_updates_store_and_open_unmodified_editor_across_frames() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    let gate = app.use_gated_settings_io();

    app.toggle_settings();
    let _ = window_frame(&ctx, &mut app, VIEWPORT, Vec::new());

    assert!(app.persist_config_change("appearance.theme", |cfg| {
        cfg.appearance.theme = AppearanceTheme::Light;
    }));

    // Render frames while the single-setting save is in flight: the open
    // unmodified editor must not revert the newly applied runtime config.
    for _ in 0..2 {
        let _ = window_frame(&ctx, &mut app, VIEWPORT, Vec::new());
        assert_eq!(app.template_config.appearance.theme, AppearanceTheme::Light);
    }

    gate.step();
    let _ = window_frame(&ctx, &mut app, VIEWPORT, Vec::new());

    let editor = app.settings.as_ref().expect("open");
    assert!(editor.original.contains("theme: light"));
    assert!(editor.buffer.contains("theme: light"));
    assert_eq!(editor.buffer, editor.original);
    assert_eq!(app.template_config.appearance.theme, AppearanceTheme::Light);

    let stored = Config::load(Some(&app.config_path)).expect("load persisted store");
    assert_eq!(stored.appearance.theme, AppearanceTheme::Light);
}

#[test]
fn two_saves_in_a_row_wait_for_the_second_reply_before_leaving_saving() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    let gate = app.use_gated_settings_io();

    app.toggle_settings();
    let _ = window_frame(&ctx, &mut app, VIEWPORT, Vec::new());

    if let Some(editor) = app.settings.as_mut() {
        editor.buffer = yaml_with_theme("light");
    }
    app.save_settings();
    assert!(matches!(
        app.settings.as_ref().expect("open").status,
        SettingsStatus::Saving
    ));

    // Queue a second save before the first finishes.
    if let Some(editor) = app.settings.as_mut() {
        editor.buffer = yaml_with_theme("dark");
    }
    let _ = window_frame(&ctx, &mut app, VIEWPORT, Vec::new());
    app.save_settings();
    assert_eq!(app.template_config.appearance.theme, AppearanceTheme::Dark);

    // First save finishes: must not leave Saving or clobber the second save's draft/runtime.
    gate.step();
    let _ = window_frame(&ctx, &mut app, VIEWPORT, Vec::new());
    {
        let editor = app.settings.as_ref().expect("open");
        assert!(
            matches!(editor.status, SettingsStatus::Saving),
            "status must remain Saving until the second save finishes"
        );
        assert!(editor.original.contains("theme: light"));
        assert!(editor.buffer.contains("theme: dark"));
    }
    assert_eq!(app.template_config.appearance.theme, AppearanceTheme::Dark);

    // Second save finishes: leaves Saving and adopts dark.
    gate.step();
    let _ = window_frame(&ctx, &mut app, VIEWPORT, Vec::new());
    {
        let editor = app.settings.as_ref().expect("open");
        assert!(matches!(editor.status, SettingsStatus::Saved));
        assert!(editor.original.contains("theme: dark"));
        assert_eq!(editor.buffer, editor.original);
    }
    assert_eq!(app.template_config.appearance.theme, AppearanceTheme::Dark);

    let stored = Config::load(Some(&app.config_path)).expect("load final store");
    assert_eq!(stored.appearance.theme, AppearanceTheme::Dark);
}

#[test]
fn save_while_older_reload_is_in_flight_keeps_saved_config_and_completes_save() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    let gate = app.use_gated_settings_io();

    let mut older_disk = Config::default();
    older_disk.appearance.theme = AppearanceTheme::Light;
    Config::save(&app.config_path, &older_disk).expect("seed disk store");

    let reload_id = app.settings_io.reload(app.config_path.clone());
    app.pending_reload_request = Some(reload_id);

    app.toggle_settings();
    if let Some(editor) = app.settings.as_mut() {
        editor.buffer = yaml_with_theme("dark");
    }
    app.save_settings();
    assert_eq!(app.template_config.appearance.theme, AppearanceTheme::Dark);

    // Step 1: older reload finishes first (reads Light before the save writes Dark).
    gate.step();
    let _ = window_frame(&ctx, &mut app, VIEWPORT, Vec::new());
    assert!(app.pending_reload_request.is_none());
    assert_eq!(app.template_config.appearance.theme, AppearanceTheme::Dark);
    {
        let editor = app.settings.as_ref().expect("open");
        assert!(matches!(editor.status, SettingsStatus::Saving));
        assert!(editor.buffer.contains("theme: dark"));
    }

    // Step 2: the save finishes and updates the editor and store.
    gate.step();
    let _ = window_frame(&ctx, &mut app, VIEWPORT, Vec::new());
    {
        let editor = app.settings.as_ref().expect("open");
        assert!(matches!(editor.status, SettingsStatus::Saved));
        assert!(editor.original.contains("theme: dark"));
        assert_eq!(editor.buffer, editor.original);
    }
    assert_eq!(app.template_config.appearance.theme, AppearanceTheme::Dark);
    let stored = Config::load(Some(&app.config_path)).expect("load saved store");
    assert_eq!(stored.appearance.theme, AppearanceTheme::Dark);
}

#[test]
fn external_store_change_while_editor_is_open() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    let gate = app.use_gated_settings_io();

    // Case 1: editor is open with no unsaved edits -> reload adopts disk change
    // and subsequent frames do not revert it.
    app.toggle_settings();
    let _ = window_frame(&ctx, &mut app, VIEWPORT, Vec::new());

    let mut external = Config::default();
    external.appearance.theme = AppearanceTheme::Light;
    Config::save(&app.config_path, &external).expect("external write");

    let req1 = app.settings_io.reload(app.config_path.clone());
    app.pending_reload_request = Some(req1);
    gate.step();
    let _ = window_frame(&ctx, &mut app, VIEWPORT, Vec::new());
    let _ = window_frame(&ctx, &mut app, VIEWPORT, Vec::new());

    assert_eq!(app.template_config.appearance.theme, AppearanceTheme::Light);
    {
        let editor = app.settings.as_ref().expect("open");
        assert!(editor.original.contains("theme: light"));
        assert!(editor.buffer.contains("theme: light"));
        assert_eq!(editor.buffer, editor.original);
    }

    // Case 2: editor has unsaved edits -> external reload keeps user's draft and
    // live preview while updating `original` to the disk baseline.
    if let Some(editor) = app.settings.as_mut() {
        editor.buffer = yaml_with_theme("dark");
    }
    let _ = window_frame(&ctx, &mut app, VIEWPORT, Vec::new());
    assert_eq!(app.template_config.appearance.theme, AppearanceTheme::Dark);

    let mut external_two = Config::default();
    external_two.appearance.theme = AppearanceTheme::Auto;
    Config::save(&app.config_path, &external_two).expect("second external write");

    let req2 = app.settings_io.reload(app.config_path.clone());
    app.pending_reload_request = Some(req2);
    gate.step();
    let _ = window_frame(&ctx, &mut app, VIEWPORT, Vec::new());

    assert_eq!(app.template_config.appearance.theme, AppearanceTheme::Dark);
    let editor = app.settings.as_ref().expect("open");
    assert!(editor.buffer.contains("theme: dark"));
    assert!(editor.original.contains("theme: auto"));
    assert_ne!(editor.buffer, editor.original);
}
