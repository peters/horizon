use horizon_core::{AppearanceTheme, Config};

use super::super::SettingsStatus;
use super::{ephemeral, find_text, window_frame};
use crate::app::test_support::test_app_with_startup;

mod home_writes;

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

#[test]
fn own_save_updates_mtime_and_does_not_reload_across_the_two_second_gate() {
    use std::time::{Duration, Instant};

    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    let gate = app.use_gated_settings_io();
    let t0 = Instant::now();

    assert!(app.config_last_mtime.is_none());
    app.poll_config_reload_at(t0);
    assert_eq!(app.settings_io.submitted_count(), 0);

    // Programmatic save (`SaveOrigin::Config`) while the settings editor is closed.
    assert!(app.persist_config_change("appearance.theme", |cfg| {
        cfg.appearance.theme = AppearanceTheme::Light;
    }));
    assert_eq!(app.settings_io.submitted_count(), 1);
    assert!(app.settings_io.is_busy());

    // Even past the 2 s gate, polling while our own save is in flight must not
    // queue a reload of an unacknowledged write.
    app.poll_config_reload_at(t0 + Duration::from_secs(5));
    assert!(app.pending_reload_request.is_none());
    assert_eq!(app.settings_io.submitted_count(), 1);

    gate.step();
    app.apply_settings_io();
    assert!(!app.settings_io.is_busy());
    let expected_mtime = crate::app::util::settings_mtime(&app.config_path);
    assert!(expected_mtime.is_some());
    assert_eq!(app.config_last_mtime, expected_mtime);

    // Crossing the 2 s gate after our own save must not reload what we just wrote.
    app.poll_config_reload_at(t0 + Duration::from_secs(3));
    assert!(app.pending_reload_request.is_none());
    assert!(!app.settings_io.is_busy());
    assert_eq!(app.settings_io.submitted_count(), 1);

    // Settings editor save (`SaveOrigin::Editor`), then close editor and cross gate.
    app.toggle_settings();
    if let Some(editor) = app.settings.as_mut() {
        editor.buffer = yaml_with_theme("dark");
    }
    app.save_settings();
    assert_eq!(app.settings_io.submitted_count(), 2);
    gate.step();
    let _ = window_frame(&ctx, &mut app, VIEWPORT, Vec::new());
    app.close_settings();
    assert_eq!(
        app.config_last_mtime,
        crate::app::util::settings_mtime(&app.config_path)
    );

    app.poll_config_reload_at(t0 + Duration::from_secs(6));
    assert!(app.pending_reload_request.is_none());
    assert!(!app.settings_io.is_busy());
    assert_eq!(
        app.settings_io.submitted_count(),
        2,
        "editor save must also record mtime and avoid self-reload after closing Settings"
    );
}

#[test]
fn external_store_change_reloads_when_two_second_gate_opens() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    let gate = app.use_gated_settings_io();
    let t0 = Instant::now();

    // Perform an own save so the store exists and `config_last_mtime` matches it.
    assert!(app.persist_config_change("appearance.theme", |cfg| {
        cfg.appearance.theme = AppearanceTheme::Light;
    }));
    gate.step();
    app.apply_settings_io();
    let own_mtime = app.config_last_mtime.expect("own save recorded store mtime");
    assert_eq!(app.settings_io.submitted_count(), 1);

    app.poll_config_reload_at(t0);
    assert_eq!(app.settings_io.submitted_count(), 1);

    // Simulate another process updating the settings store with a distinct mtime.
    let mut external = Config::default();
    external.appearance.theme = AppearanceTheme::Dark;
    Config::save(&app.config_path, &external).expect("external process saves store");
    let store_path = horizon_core::config_store::ConfigStore::resolve(&app.config_path)
        .path()
        .to_path_buf();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&store_path)
        .expect("open store for mtime bump")
        .set_modified(own_mtime + Duration::from_secs(2))
        .expect("advance store mtime");

    // Before the 2 s gate elapses, no reload starts yet.
    app.poll_config_reload_at(t0 + Duration::from_millis(1_999));
    assert!(app.pending_reload_request.is_none());
    assert_eq!(app.settings_io.submitted_count(), 1);

    // Once the 2 s gate elapses, the external change starts a reload and wakes the UI.
    app.poll_config_reload_at(t0 + Duration::from_secs(2));
    assert!(app.pending_reload_request.is_some());
    assert!(app.settings_io.is_busy());
    assert_eq!(app.settings_io.submitted_count(), 2);

    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_cb = Arc::clone(&wakes);
    ctx.set_repaint_observer(move |info| {
        if info.delay.is_zero() {
            wakes_cb.fetch_add(1, Ordering::AcqRel);
        }
    });
    gate.step();
    assert_eq!(
        wakes.load(Ordering::Acquire),
        1,
        "settings thread must wake the UI exactly once when reload completes"
    );

    app.apply_settings_io();
    assert!(app.pending_reload_request.is_none());
    assert!(!app.settings_io.is_busy());
    assert_eq!(app.template_config.appearance.theme, AppearanceTheme::Dark);

    // Crossing the gate again must not reload a second time.
    app.poll_config_reload_at(t0 + Duration::from_secs(4));
    assert!(app.pending_reload_request.is_none());
    assert_eq!(app.settings_io.submitted_count(), 2);
}

fn step_focused_frame(ctx: &egui::Context, app: &mut crate::app::HorizonApp, time: &mut f64) -> std::time::Duration {
    use crate::app::test_support::{raw_input, run_app_frame_with_input};

    let mut input = raw_input(VIEWPORT, None);
    input.time = Some(*time);
    input.focused = true;
    *time += 0.05;
    let output = run_app_frame_with_input(ctx, app, input);
    output
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .map_or(std::time::Duration::MAX, |vp| vp.repaint_delay)
}

fn assert_zero_idle_repaints_crossing_reload_gate(
    ctx: &egui::Context,
    app: &mut crate::app::HorizonApp,
    time: &mut f64,
    expected_submitted: u64,
) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    let idle_repaints = Arc::new(AtomicUsize::new(0));
    let idle_repaints_cb = Arc::clone(&idle_repaints);
    ctx.set_repaint_observer(move |_| {
        idle_repaints_cb.fetch_add(1, Ordering::AcqRel);
    });
    app.force_config_reload_gate_due();
    for frame_idx in 0..60 {
        if frame_idx == 30 {
            app.force_config_reload_gate_due();
        }
        let delay = step_focused_frame(ctx, app, time);
        assert_eq!(
            delay,
            Duration::MAX,
            "idle frame {frame_idx} after settled settings save requested repaint {delay:?} (causes={:?})",
            ctx.repaint_causes()
        );
    }
    assert_eq!(
        idle_repaints.load(Ordering::Acquire),
        0,
        "60 idle frames after a settled settings save must request zero repaints"
    );
    assert_eq!(
        app.settings_io.submitted_count(),
        expected_submitted,
        "crossing the 2 s gate must not trigger a self-reload"
    );
}

#[test]
fn settings_save_does_not_poll_at_50ms_while_busy_and_idles_with_zero_repaints_after_settling() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use crate::app::test_support::{isolate_startup_background_workers, settle_startup_background_work};

    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    isolate_startup_background_workers(&mut app);
    let gate = app.use_gated_settings_io();

    let mut t = ctx.input(|input| input.time) + 1.0;
    settle_startup_background_work(&mut app, &[], |app| {
        let _ = step_focused_frame(&ctx, app, &mut t);
    });
    // Advance past egui's Area fade-in animations (~83 ms) so only steady-state
    // idle frames remain before queueing the gated save.
    for _ in 0..8 {
        let _ = step_focused_frame(&ctx, &mut app, &mut t);
    }
    settle_startup_background_work(&mut app, &[], |app| {
        let _ = step_focused_frame(&ctx, app, &mut t);
    });

    // Queue a non-theme setting change and hold it in flight behind the gate.
    assert!(app.persist_config_change("remote_hosts.default_workspace", |cfg| {
        cfg.remote_hosts.default_workspace = "tide-pool".to_string();
    }));
    assert!(app.settings_io.is_busy());

    let busy_repaints = Arc::new(AtomicUsize::new(0));
    let busy_repaints_cb = Arc::clone(&busy_repaints);
    ctx.set_repaint_observer(move |info| {
        if info.delay <= Duration::from_millis(50) {
            busy_repaints_cb.fetch_add(1, Ordering::AcqRel);
        }
    });
    for frame_idx in 0..3 {
        let delay = step_focused_frame(&ctx, &mut app, &mut t);
        assert!(
            delay > Duration::from_millis(50),
            "busy frame {frame_idx} must not poll settings_io at 50 ms (got {delay:?}, causes={:?})",
            ctx.repaint_causes()
        );
    }
    assert_eq!(
        busy_repaints.load(Ordering::Acquire),
        0,
        "settings_io must not request 50 ms polling repaints while a save is in flight"
    );

    // Releasing the worker wakes the UI context exactly once.
    let worker_wakes = Arc::new(AtomicUsize::new(0));
    let worker_wakes_cb = Arc::clone(&worker_wakes);
    ctx.set_repaint_observer(move |info| {
        if info.delay.is_zero() {
            worker_wakes_cb.fetch_add(1, Ordering::AcqRel);
        }
    });
    gate.step();
    assert_eq!(
        worker_wakes.load(Ordering::Acquire),
        1,
        "settings worker must wake the UI exactly once when the save reply is ready"
    );

    // Settle the save reply and cross the 2 s reload gate deterministically.
    settle_startup_background_work(&mut app, &[], |app| {
        let _ = step_focused_frame(&ctx, app, &mut t);
    });
    assert!(!app.settings_io.is_busy());
    assert_eq!(app.settings_io.submitted_count(), 1);

    assert_zero_idle_repaints_crossing_reload_gate(&ctx, &mut app, &mut t, 1);
}
