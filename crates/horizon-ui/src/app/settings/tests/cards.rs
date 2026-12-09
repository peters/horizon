use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_core::named_secrets::{NamedSecretState, NamedSecretVault, NamedSecretWorkbench, SecretName, SecretStore};
use horizon_core::{Config, PanelKind};

use super::super::SettingsTab;
use super::{click_at, ephemeral, find_text, painted_texts, window_frame};
use crate::app::test_support::test_app_with_startup;

fn wait_until_idle(bench: &mut NamedSecretWorkbench) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while bench.is_busy() && Instant::now() < deadline {
        bench.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!bench.is_busy(), "named secret workbench did not settle");
}

fn select_all_and_type(text: &str) -> Vec<egui::Event> {
    vec![
        egui::Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        },
        egui::Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        },
        egui::Event::Text(text.to_string()),
    ]
}

#[test]
fn shortcuts_cards_edit_binding_show_conflict_and_built_in_rows() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;
    let viewport = [2200.0_f32, 1400.0];

    app.toggle_settings();
    if let Some(editor) = app.settings.as_mut() {
        editor.active_tab = SettingsTab::Shortcuts;
    }
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let output = window_frame(&ctx, &mut app, viewport, Vec::new());

    for heading in ["GLOBAL", "VIEW", "BUILT IN", "Not editable"] {
        assert!(
            find_text(&output, heading).is_some(),
            "missing Shortcuts heading/tag {heading:?}"
        );
    }
    for builtin_row in ["Copy Selection", "Paste", "Reconnect SSH Panel"] {
        assert!(
            find_text(&output, builtin_row).is_some(),
            "missing Built in row {builtin_row:?}"
        );
    }

    // Click the Command Palette binding chip ("Ctrl+Shift+K") and change it to "Alt+P".
    let default_binding = app.template_config.shortcuts.command_palette.clone();
    let chip_rect = find_text(&output, &default_binding).expect("Command Palette chip text");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(chip_rect.center()));
    let _ = window_frame(&ctx, &mut app, viewport, select_all_and_type("Alt+P"));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());

    assert_eq!(app.template_config.shortcuts.command_palette, "Alt+P");
    let parsed = Config::from_yaml(&app.settings.as_ref().expect("open").buffer).expect("valid yaml");
    assert_eq!(parsed.shortcuts.command_palette, "Alt+P");

    // Introduce a duplicate binding conflict between Command Palette and New Terminal.
    let new_term_binding = app.template_config.shortcuts.new_terminal.clone();
    if let Some(editor) = app.settings.as_mut()
        && let Some(cfg) = editor.editing_config.as_mut()
    {
        cfg.shortcuts.command_palette = new_term_binding;
        editor.buffer = cfg.to_yaml().expect("yaml");
    }
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let conflict_output = window_frame(&ctx, &mut app, viewport, Vec::new());
    let conflict_err = app
        .settings
        .as_ref()
        .and_then(|e| e.editing_config())
        .and_then(|c| c.shortcuts.resolve().err())
        .expect("duplicate binding must fail resolve");
    let horizon_core::Error::Config(expected_msg) = conflict_err else {
        panic!("expected Config error");
    };
    assert!(
        painted_texts(&conflict_output)
            .iter()
            .any(|(text, _)| text.contains(&expected_msg)),
        "conflict error {expected_msg:?} must render on screen"
    );
}

#[test]
fn toggle_conversation_view_shortcut_is_hidden_when_flag_off_and_refuses_duplicates_when_on() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;
    let viewport = [2200.0_f32, 1400.0];

    // Flag off: Toggle Conversation View is absent from Settings > Shortcuts.
    let mut off_cfg = app.template_config.clone();
    off_cfg.features.conversation_view = false;
    app.apply_runtime_config(&off_cfg);
    app.toggle_settings();
    if let Some(editor) = app.settings.as_mut() {
        editor.active_tab = SettingsTab::Shortcuts;
    }
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let flag_off_output = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert!(
        find_text(&flag_off_output, "Toggle Conversation View").is_none(),
        "Toggle Conversation View row must not show when conversation_view flag is off"
    );

    // Enable the flag and customize another shortcut first.
    let mut cfg = app.template_config.clone();
    cfg.features.conversation_view = true;
    cfg.shortcuts.new_terminal = "Ctrl+Shift+T".to_string();
    app.apply_runtime_config(&cfg);
    if let Some(editor) = app.settings.as_mut() {
        editor.editing_config = Some(cfg.clone());
        editor.buffer = cfg.to_yaml().expect("valid yaml");
        editor.original = editor.buffer.clone();
    }
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let flag_on_output = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert!(
        find_text(&flag_on_output, "Toggle Conversation View").is_some(),
        "Toggle Conversation View row must show when conversation_view flag is on"
    );
    assert!(
        painted_texts(&flag_on_output)
            .iter()
            .all(|(text, _)| !text.contains("shortcut cannot be empty")),
        "unbound Toggle Conversation View must not show a validation error"
    );

    // Binding Toggle Conversation View to a key another action uses is refused with the
    // existing duplicate message and leaves every other shortcut intact.
    if let Some(editor) = app.settings.as_mut()
        && let Some(editing) = editor.editing_config.as_mut()
    {
        editing.shortcuts.toggle_conversation_view = "Ctrl+Shift+T".to_string();
        editor.buffer = editing.to_yaml().expect("yaml");
    }
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let conflict_output = window_frame(&ctx, &mut app, viewport, Vec::new());
    let conflict_err = app
        .settings
        .as_ref()
        .and_then(|e| e.editing_config())
        .and_then(|c| c.shortcuts.resolve().err())
        .expect("duplicate binding must fail resolve");
    let horizon_core::Error::Config(expected_msg) = conflict_err else {
        panic!("expected Config error");
    };
    assert!(
        expected_msg.contains("duplicate shortcut"),
        "expected duplicate shortcut message, got {expected_msg:?}"
    );
    assert!(
        painted_texts(&conflict_output)
            .iter()
            .any(|(text, _)| text.contains(&expected_msg)),
        "conflict error {expected_msg:?} must render on screen"
    );

    // Saving refuses the invalid config and keeps every existing shortcut untouched.
    app.save_settings();
    assert_eq!(app.template_config.shortcuts.new_terminal, "Ctrl+Shift+T");
    assert!(app.template_config.shortcuts.toggle_conversation_view.is_empty());
    assert_eq!(
        app.shortcuts.new_terminal,
        horizon_core::ShortcutBinding::parse("Ctrl+Shift+T").expect("valid shortcut")
    );
    assert_eq!(app.shortcuts.toggle_conversation_view, None);
}

#[test]
fn presets_card_supports_add_rename_kind_change_and_delete() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;
    let viewport = [2200.0_f32, 1400.0];

    app.toggle_settings();
    if let Some(editor) = app.settings.as_mut() {
        editor.active_tab = SettingsTab::Presets;
    }
    let initial_count = app.template_config.presets.len();
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let output = window_frame(&ctx, &mut app, viewport, Vec::new());

    assert!(find_text(&output, "PANEL PRESETS").is_some());
    assert!(
        painted_texts(&output)
            .iter()
            .any(|(t, _)| t.contains("Templates for quickly creating new panels via the command palette."))
    );

    // Add a preset via "New preset".
    let new_btn = find_text(&output, "New preset").expect("New preset button");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(new_btn.center()));
    let after_add = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert_eq!(app.template_config.presets.len(), initial_count + 1);
    assert_eq!(app.template_config.presets.last().expect("added").name, "New Preset");

    // Rename the newly added preset.
    let name_rect = find_text(&after_add, "New Preset").expect("New Preset name field");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(name_rect.center()));
    let _ = window_frame(&ctx, &mut app, viewport, select_all_and_type("Build Runner"));
    let after_rename = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert_eq!(
        app.template_config.presets.last().expect("renamed").name,
        "Build Runner"
    );

    // Change kind of the renamed preset to SSH via its Kind combo box.
    let renamed_rect = find_text(&after_rename, "Build Runner").expect("Build Runner field");
    let kind_combo_rect = painted_texts(&after_rename)
        .into_iter()
        .filter(|(text, rect)| text == "Shell" && (rect.center().y - renamed_rect.center().y).abs() <= 20.0)
        .map(|(_, rect)| rect)
        .max_by(|a, b| a.min.x.total_cmp(&b.min.x))
        .expect("Kind combo for Build Runner");
    let _ = window_frame(
        &ctx,
        &mut app,
        viewport,
        vec![egui::Event::PointerMoved(kind_combo_rect.center())],
    );
    let _ = window_frame(&ctx, &mut app, viewport, click_at(kind_combo_rect.center()));
    let popup_output = window_frame(&ctx, &mut app, viewport, Vec::new());
    let ssh_opt = painted_texts(&popup_output)
        .into_iter()
        .filter(|(text, rect)| {
            text == "SSH"
                && (rect.min.x - kind_combo_rect.min.x).abs() <= 30.0
                && (rect.center().y - kind_combo_rect.center().y).abs() > 10.0
        })
        .map(|(_, rect)| rect)
        .max_by(|a, b| a.min.y.total_cmp(&b.min.y))
        .expect("SSH option in Kind popup");
    let _ = window_frame(
        &ctx,
        &mut app,
        viewport,
        vec![egui::Event::PointerMoved(ssh_opt.center())],
    );
    let _ = window_frame(&ctx, &mut app, viewport, click_at(ssh_opt.center()));
    let after_kind = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert_eq!(
        app.template_config.presets.last().expect("kind changed").kind,
        PanelKind::Ssh
    );

    // Delete the renamed preset via its Delete button.
    let renamed_rect = find_text(&after_kind, "Build Runner").expect("Build Runner field before delete");
    let delete_btn = painted_texts(&after_kind)
        .into_iter()
        .filter(|(text, rect)| text == "Delete" && (rect.center().y - renamed_rect.center().y).abs() <= 20.0)
        .map(|(_, rect)| rect)
        .next()
        .expect("Delete button on Build Runner row");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(delete_btn.center()));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert_eq!(app.template_config.presets.len(), initial_count);
    assert!(
        !app.template_config.presets.iter().any(|p| p.name == "Build Runner"),
        "deleted preset must be removed from config"
    );
}

#[test]
fn secrets_cards_support_store_replace_and_delete_with_confirm() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;
    let viewport = [2200.0_f32, 1400.0];

    let store = SecretStore::in_memory().expect("in-memory store");
    let vault = Arc::new(NamedSecretVault::from_memory(store));
    app.named_secrets = NamedSecretWorkbench::spawn(vault, &[], None);

    app.toggle_settings();
    if let Some(editor) = app.settings.as_mut() {
        editor.active_tab = SettingsTab::Secrets;
    }
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let output = window_frame(&ctx, &mut app, viewport, Vec::new());

    // Fill name and value in "ADD A SECRET" and click "Store".
    let name_hint = find_text(&output, "EXAMPLE_AGENT_TOKEN").expect("secret name hint");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(name_hint.center()));
    let _ = window_frame(&ctx, &mut app, viewport, select_all_and_type("EXAMPLE_AGENT_TOKEN"));

    let value_hint = find_text(&output, "Secret value").expect("secret value hint");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(value_hint.center()));
    let _ = window_frame(&ctx, &mut app, viewport, select_all_and_type("DEMO_SECRET_VALUE_1"));

    let ready_output = window_frame(&ctx, &mut app, viewport, Vec::new());
    let store_btn = find_text(&ready_output, "Store").expect("Store button");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(store_btn.center()));
    wait_until_idle(&mut app.named_secrets);
    let after_store = window_frame(&ctx, &mut app, viewport, Vec::new());

    assert_eq!(
        app.template_config.secrets.names,
        vec!["EXAMPLE_AGENT_TOKEN".to_owned()]
    );
    assert_eq!(
        app.named_secrets
            .state(&SecretName::parse("EXAMPLE_AGENT_TOKEN").expect("valid")),
        NamedSecretState::Present
    );

    // Replace value flow.
    let replace_btn = find_text(&after_store, "Replace value").expect("Replace value button");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(replace_btn.center()));
    let replace_open = window_frame(&ctx, &mut app, viewport, Vec::new());
    let replace_cancel = find_text(&replace_open, "Cancel").expect("Replace Cancel button");
    // The replacement Secret value field sits to the left of Store / Cancel on the same row.
    let replace_value_hint = painted_texts(&replace_open)
        .into_iter()
        .filter(|(text, rect)| text == "Secret value" && (rect.center().y - replace_cancel.center().y).abs() <= 48.0)
        .map(|(_, rect)| rect)
        .next()
        .expect("replacement value field");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(replace_value_hint.center()));
    let _ = window_frame(&ctx, &mut app, viewport, select_all_and_type("DEMO_SECRET_VALUE_2"));
    let replace_ready = window_frame(&ctx, &mut app, viewport, Vec::new());
    let replace_store = painted_texts(&replace_ready)
        .into_iter()
        .filter(|(text, rect)| text == "Store" && (rect.center().y - replace_cancel.center().y).abs() <= 48.0)
        .map(|(_, rect)| rect)
        .next()
        .expect("replacement Store button");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(replace_store.center()));
    wait_until_idle(&mut app.named_secrets);
    let after_replace = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert!(
        find_text(&after_replace, "Cancel").is_none(),
        "replacement inline form closes after Store"
    );

    // Delete with confirm flow.
    let delete_btn = find_text(&after_replace, "Delete").expect("Delete button");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(delete_btn.center()));
    let confirm_open = window_frame(&ctx, &mut app, viewport, Vec::new());
    let confirm_btn = find_text(&confirm_open, "Confirm delete").expect("Confirm delete button");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(confirm_btn.center()));
    wait_until_idle(&mut app.named_secrets);
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());

    assert!(
        app.template_config.secrets.names.is_empty(),
        "confirmed delete removes secret name from config"
    );
}

#[test]
fn shortcuts_presets_and_secrets_fit_wide_and_narrow_without_horizontal_overflow() {
    for viewport in [[1440.0_f32, 900.0], [800.0, 600.0]] {
        let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
        app.initial_pan_done = true;
        app.root_viewport_stabilizer = None;

        let store = SecretStore::in_memory().expect("in-memory store");
        let vault = Arc::new(NamedSecretVault::from_memory(store));
        app.named_secrets = NamedSecretWorkbench::spawn(vault, &[], None);

        app.toggle_settings();
        if let Some(editor) = app.settings.as_mut()
            && let Some(cfg) = editor.editing_config.as_mut()
        {
            cfg.secrets.names.push("EXAMPLE_AGENT_TOKEN".to_owned());
            editor.buffer = cfg.to_yaml().expect("yaml");
        }

        let expected_width = super::super::settings_panel_default_width(viewport[0]);
        for tab in [SettingsTab::Shortcuts, SettingsTab::Presets, SettingsTab::Secrets] {
            if let Some(editor) = app.settings.as_mut() {
                editor.active_tab = tab;
            }
            let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
            let output = window_frame(&ctx, &mut app, viewport, Vec::new());
            let panel_rect = app.settings.as_ref().and_then(|e| e.panel_rect).expect("panel_rect");
            assert!(
                (panel_rect.width() - expected_width).abs() <= 1.0,
                "{tab:?} at {viewport:?} kept panel width {expected_width}, got {}",
                panel_rect.width()
            );

            // Every painted text inside the content area stays within the panel's right edge.
            for (text, rect) in painted_texts(&output) {
                if rect.min.x >= panel_rect.min.x && rect.min.y > panel_rect.min.y + 120.0 {
                    assert!(
                        rect.max.x <= panel_rect.max.x + 1.0,
                        "{tab:?} at {viewport:?}: text {text:?} overflowed panel right edge ({} > {})",
                        rect.max.x,
                        panel_rect.max.x
                    );
                }
            }
        }
    }
}
