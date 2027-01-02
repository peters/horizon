use std::collections::BTreeMap;

use horizon_core::Config;
use horizon_core::browser::remote::{
    ControlEndpoint, CredentialBinding, CredentialReference, CredentialStoreKind, RemoteAdapterKind,
    RemoteAuthentication, RemoteProviderProfile, RemoteSessionLimits,
};
use horizon_core::browser::route::BrowserRoute;
use horizon_core::remote_browser_credential::{CredentialWorkbench, FakeCredentialStore};

use super::super::SettingsTab;
use super::{click_at, ephemeral, find_text, painted_texts, window_frame};
use crate::app::test_support::test_app_with_startup;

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

fn bearer_profile(endpoint: &str, token_ref: &str, binding: Option<CredentialBinding>) -> RemoteProviderProfile {
    let mut credential_bindings = BTreeMap::new();
    if let Some(binding) = binding {
        credential_bindings.insert(CredentialReference::from(token_ref), binding);
    }
    RemoteProviderProfile {
        adapter: RemoteAdapterKind::Webdriver,
        endpoint: ControlEndpoint::parse(endpoint).expect("valid endpoint"),
        authentication: RemoteAuthentication::Bearer {
            token_ref: CredentialReference::from(token_ref),
        },
        credential_bindings,
        limits: RemoteSessionLimits::default(),
    }
}

fn fake_workbench() -> CredentialWorkbench {
    CredentialWorkbench::with_opener(Box::new(|| Ok(Box::new(FakeCredentialStore::new()))))
}

#[test]
fn browser_routes_card_supports_add_edit_and_delete() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;
    app.remote_browser_credentials = fake_workbench();
    let viewport = [2200.0_f32, 1600.0];

    app.toggle_settings();
    if let Some(editor) = app.settings.as_mut() {
        editor.active_tab = SettingsTab::RemoteBrowsers;
    }
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let output = window_frame(&ctx, &mut app, viewport, Vec::new());

    assert!(find_text(&output, "BROWSER NETWORK ROUTES").is_some());
    assert!(
        find_text(&output, "+ Add route").is_none(),
        "old + Add route button must be replaced by Add route"
    );

    // Click "Add route" in the card heading.
    let add_btn = find_text(&output, "Add route").expect("Add route button");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(add_btn.center()));
    let after_add = window_frame(&ctx, &mut app, viewport, Vec::new());

    assert_eq!(app.template_config.browser_routes.0.len(), 1);
    assert_eq!(app.template_config.browser_routes.0[0].name, "route-1");

    // Rename the added route to "route.example.test".
    let name_rect = find_text(&after_add, "route-1").expect("route-1 name field");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(name_rect.center()));
    let _ = window_frame(&ctx, &mut app, viewport, select_all_and_type("route.example.test"));
    let after_edit = window_frame(&ctx, &mut app, viewport, Vec::new());

    assert_eq!(app.template_config.browser_routes.0[0].name, "route.example.test");
    let parsed = Config::from_yaml(&app.settings.as_ref().expect("open").buffer).expect("valid yaml");
    assert_eq!(parsed.browser_routes.0[0].name, "route.example.test");

    let picker = find_text(&after_edit, "Direct").expect("default route");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(picker.center()));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let menu = window_frame(&ctx, &mut app, viewport, Vec::new());
    let choice = painted_texts(&menu)
        .into_iter()
        .rev()
        .find(|(text, _)| text == "route.example.test")
        .expect("route in menu")
        .1;
    let _ = window_frame(&ctx, &mut app, viewport, click_at(choice.center()));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert_eq!(app.template_config.browser_routes.default_name(), "route.example.test");
    let parsed = Config::from_yaml(&app.settings.as_ref().expect("open").buffer).expect("valid yaml");
    assert_eq!(parsed.browser_routes, app.template_config.browser_routes);

    // Delete stays disabled until the person selects a different default.
    let edited_rect = find_text(&after_edit, "route.example.test").expect("edited route field");
    let delete_btn = painted_texts(&after_edit)
        .into_iter()
        .filter(|(text, rect)| text == "Delete" && (rect.center().y - edited_rect.center().y).abs() <= 24.0)
        .map(|(_, rect)| rect)
        .next()
        .expect("Delete button on route row");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(delete_btn.center()));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert_eq!(app.template_config.browser_routes.0.len(), 1);
    let _ = window_frame(&ctx, &mut app, viewport, click_at(picker.center()));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let menu = window_frame(&ctx, &mut app, viewport, Vec::new());
    let direct = find_text(&menu, "Direct").expect("direct in menu");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(direct.center()));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert_eq!(app.template_config.browser_routes.default_name(), "direct");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(delete_btn.center()));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());

    assert!(
        app.template_config.browser_routes.0.is_empty(),
        "deleting the route must remove it from config"
    );
}

#[test]
fn two_providers_with_separate_credential_sets_draw_rows_and_auth_cards() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;
    app.remote_browser_credentials = fake_workbench();
    let viewport = [2200.0_f32, 1600.0];

    app.toggle_settings();
    if let Some(editor) = app.settings.as_mut() {
        editor.active_tab = SettingsTab::RemoteBrowsers;
        if let Some(cfg) = editor.editing_config.as_mut() {
            cfg.browser.remote.providers.insert(
                "example-provider".to_string(),
                bearer_profile(
                    "https://grid-a.example.test/wd/hub",
                    "EXAMPLE_PROVIDER_KEY",
                    Some(CredentialBinding {
                        store: CredentialStoreKind::Session,
                        slot: None,
                    }),
                ),
            );
            cfg.browser.remote.providers.insert(
                "second-provider".to_string(),
                bearer_profile("https://grid-b.example.test/wd/hub", "SECOND_PROVIDER_KEY", None),
            );
            editor.buffer = cfg.to_yaml().expect("yaml");
        }
    }

    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let output = window_frame(&ctx, &mut app, viewport, Vec::new());

    for expected in [
        "PROVIDERS",
        "CREDENTIAL STORES",
        "PORTABLE PROFILE",
        "BROWSER NETWORK ROUTES",
        "example-provider",
        "second-provider",
        "EXAMPLE_PROVIDER_KEY",
        "SECOND_PROVIDER_KEY",
        "session-only",
        "unbound",
        "Not bound",
    ] {
        assert!(
            find_text(&output, expected).is_some(),
            "missing expected Browsers text {expected:?}"
        );
    }

    // Both providers appear in the Providers overview card AND as their own provider cards.
    let example_count = painted_texts(&output)
        .into_iter()
        .filter(|(text, _)| text == "example-provider")
        .count();
    let second_count = painted_texts(&output)
        .into_iter()
        .filter(|(text, _)| text == "second-provider")
        .count();
    assert!(
        example_count >= 2,
        "example-provider should appear in Providers card and its own card, got {example_count}"
    );
    assert!(
        second_count >= 2,
        "second-provider should appear in Providers card and its own card, got {second_count}"
    );
}

#[test]
fn credential_bind_set_and_clear_work_without_leaking_secret_into_yaml() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;
    app.remote_browser_credentials = fake_workbench();
    let viewport = [2200.0_f32, 1600.0];

    app.toggle_settings();
    if let Some(editor) = app.settings.as_mut() {
        editor.active_tab = SettingsTab::RemoteBrowsers;
        if let Some(cfg) = editor.editing_config.as_mut() {
            cfg.browser.remote.providers.insert(
                "example-provider".to_string(),
                bearer_profile("https://grid.example.test/wd/hub", "EXAMPLE_PROVIDER_KEY", None),
            );
            editor.buffer = cfg.to_yaml().expect("yaml");
        }
    }

    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let output = window_frame(&ctx, &mut app, viewport, Vec::new());

    // Bind the unbound reference to "This session only".
    let bind_btn = find_text(&output, "This session only").expect("This session only button");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(bind_btn.center()));
    let after_bind = window_frame(&ctx, &mut app, viewport, Vec::new());

    let binding = &app.template_config.browser.remote.providers["example-provider"].credential_bindings
        [&CredentialReference::from("EXAMPLE_PROVIDER_KEY")];
    assert_eq!(binding.store, CredentialStoreKind::Session);

    // Type a secret value and click "Set for this session".
    let secret = "DEMO_SESSION_SECRET_VALUE_8831";
    let value_hint = find_text(&after_bind, "value").expect("credential value field");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(value_hint.center()));
    let _ = window_frame(&ctx, &mut app, viewport, select_all_and_type(secret));
    let ready = window_frame(&ctx, &mut app, viewport, Vec::new());

    let set_btn = find_text(&ready, "Set for this session").expect("Set for this session button");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(set_btn.center()));
    let after_set = window_frame(&ctx, &mut app, viewport, Vec::new());

    assert_eq!(app.remote_browser_credentials.session_value_count(), 1);
    let yaml_buffer = &app.settings.as_ref().expect("open").buffer;
    assert!(
        !yaml_buffer.contains(secret),
        "secret value must never appear in the YAML buffer"
    );
    assert!(
        !painted_texts(&after_set).iter().any(|(text, _)| text.contains(secret)),
        "secret value must never be painted on screen"
    );

    // Clear all session values from the Credential stores card.
    let clear_btn = find_text(&after_set, "Clear all").expect("Clear all button");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(clear_btn.center()));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());

    assert_eq!(
        app.remote_browser_credentials.session_value_count(),
        0,
        "Clear all must remove held session values"
    );
}

#[test]
fn portable_profile_export_and_import_buttons_send_their_actions() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;
    app.remote_browser_credentials = fake_workbench();
    let viewport = [2200.0_f32, 1600.0];

    app.toggle_settings();
    if let Some(editor) = app.settings.as_mut() {
        editor.active_tab = SettingsTab::RemoteBrowsers;
        if let Some(cfg) = editor.editing_config.as_mut() {
            cfg.browser.remote.providers.insert(
                "example-provider".to_string(),
                bearer_profile(
                    "https://grid.example.test/wd/hub",
                    "EXAMPLE_PROVIDER_KEY",
                    Some(CredentialBinding {
                        store: CredentialStoreKind::Session,
                        slot: None,
                    }),
                ),
            );
            editor.buffer = cfg.to_yaml().expect("yaml");
        }
    }

    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let output = window_frame(&ctx, &mut app, viewport, Vec::new());

    let export_btn = find_text(&output, "Export").expect("Export button");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(export_btn.center()));
    let after_export = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert!(
        painted_texts(&after_export)
            .iter()
            .any(|(text, _)| text.contains("Exported 1 provider(s)")),
        "Export button must write the portable profile and show status"
    );

    // Clear providers from editing config, then click Import to restore them without bindings.
    if let Some(editor) = app.settings.as_mut()
        && let Some(cfg) = editor.editing_config.as_mut()
    {
        cfg.browser.remote.providers.clear();
        editor.buffer = cfg.to_yaml().expect("yaml");
    }
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let before_import = window_frame(&ctx, &mut app, viewport, Vec::new());
    let import_btn = find_text(&before_import, "Import").expect("Import button");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(import_btn.center()));
    let after_import = window_frame(&ctx, &mut app, viewport, Vec::new());

    assert!(
        app.template_config
            .browser
            .remote
            .providers
            .contains_key("example-provider"),
        "Import button must restore the exported provider into config"
    );
    assert!(
        painted_texts(&after_import)
            .iter()
            .any(|(text, _)| text.contains("Imported ")),
        "Import button must show its status line"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn paired_device_row_shows_tags_and_forget_requires_confirm_step() {
    use super::super::remote_devices::{Action, Device, RemoteDevicesPanel};
    use crate::test_egui::DiscardTextures;

    let ctx = egui::Context::default();
    let mut panel = RemoteDevicesPanel::default();
    panel.devices = vec![
        Device {
            id: "tv-1".to_string(),
            name: "Living room".to_string(),
            available: true,
            busy: false,
        },
        Device {
            id: "tv-2".to_string(),
            name: "Meeting room".to_string(),
            available: true,
            busy: true,
        },
    ];

    let run = |panel: &mut RemoteDevicesPanel, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::Vec2::new(900.0, 700.0),
            )),
            events,
            ..Default::default()
        };
        ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                panel.render(ui);
            });
        })
        .discard_textures()
    };

    let _ = run(&mut panel, Vec::new());
    let output = run(&mut panel, Vec::new());

    for expected in [
        "PAIRED DEVICES",
        "Living room",
        "Meeting room",
        "Apple TV · Paired",
        "Discovered on network",
        "In use",
        "Stop this TV's session before forgetting its pairing.",
    ] {
        assert!(
            find_text(&output, expected).is_some(),
            "missing Devices text {expected:?}"
        );
    }

    // First click on Living room's "Forget pairing" opens confirmation without dispatching Action::Forget yet.
    let living_room = find_text(&output, "Living room").expect("Living room label");
    let forget_btn = painted_texts(&output)
        .into_iter()
        .filter(|(text, rect)| text == "Forget pairing" && (rect.center().y - living_room.center().y).abs() <= 40.0)
        .map(|(_, rect)| rect)
        .next()
        .expect("Living room Forget pairing button");
    let _ = run(&mut panel, click_at(forget_btn.center()));
    let confirm_output = run(&mut panel, Vec::new());

    assert!(
        panel.action.is_none(),
        "first Forget pairing click must ask for confirmation before emitting Action::Forget"
    );
    assert!(
        find_text(&confirm_output, "You will need the TV's code to pair again.").is_some(),
        "confirmation sentence must appear"
    );
    assert!(find_text(&confirm_output, "Cancel").is_some());

    // Confirming emits Action::Forget("tv-1").
    let cancel_rect = find_text(&confirm_output, "Cancel").expect("Cancel button");
    let confirm_forget = painted_texts(&confirm_output)
        .into_iter()
        .filter(|(text, rect)| text == "Forget pairing" && (rect.center().y - cancel_rect.center().y).abs() <= 20.0)
        .map(|(_, rect)| rect)
        .next()
        .expect("confirmed Forget pairing button");
    let _ = run(&mut panel, click_at(confirm_forget.center()));
    assert!(
        matches!(panel.action, Some(Action::Forget(ref id)) if id == "tv-1"),
        "confirmed click must emit Action::Forget for tv-1"
    );
}

#[test]
fn browsers_and_devices_fit_wide_and_narrow_without_horizontal_overflow() {
    for viewport in [[1440.0_f32, 900.0], [800.0, 600.0]] {
        let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
        app.initial_pan_done = true;
        app.root_viewport_stabilizer = None;
        app.remote_browser_credentials = fake_workbench();

        app.toggle_settings();
        if let Some(editor) = app.settings.as_mut()
            && let Some(cfg) = editor.editing_config.as_mut()
        {
            cfg.browser.remote.providers.insert(
                "example-provider".to_string(),
                bearer_profile(
                    "https://grid.example.test/wd/hub",
                    "EXAMPLE_PROVIDER_KEY",
                    Some(CredentialBinding {
                        store: CredentialStoreKind::Session,
                        slot: None,
                    }),
                ),
            );
            cfg.browser_routes.0.push(BrowserRoute {
                name: "route.example.test".to_string(),
                proxy: "socks5://127.0.0.1:1080".to_string(),
                is_default: true,
            });
            editor.buffer = cfg.to_yaml().expect("yaml");
        }

        let expected_width = super::super::settings_panel_default_width(viewport[0]);
        for tab in [SettingsTab::RemoteBrowsers, SettingsTab::RemoteDevices] {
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

fn seed_locked_os_store(app: &mut crate::app::HorizonApp) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
    use horizon_core::remote_browser_credential::{CredentialLocator, RemoteCredentialStore};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let profile = bearer_profile(
        "https://grid.example.test/wd/hub",
        "EXAMPLE_PROVIDER_KEY",
        Some(CredentialBinding {
            store: CredentialStoreKind::OsKeychain,
            slot: Some("remote-browser/example-provider/EXAMPLE_PROVIDER_KEY".into()),
        }),
    );
    let key_ref = CredentialReference::from("EXAMPLE_PROVIDER_KEY");
    let locator = CredentialLocator::new(&profile.endpoint, &key_ref, &profile.credential_bindings[&key_ref]);
    let locked_flag = Arc::new(AtomicBool::new(false));
    let mut store = FakeCredentialStore::with_shared_lock(Arc::clone(&locked_flag));
    store.put(&locator, b"tok-en").expect("seed");
    locked_flag.store(true, Ordering::SeqCst);
    app.remote_browser_credentials = CredentialWorkbench::with_opener(Box::new(move || {
        Ok(Box::new(store) as Box<dyn RemoteCredentialStore + Send>)
    }));

    app.toggle_settings();
    if let Some(editor) = app.settings.as_mut() {
        editor.active_tab = SettingsTab::RemoteBrowsers;
        if let Some(cfg) = editor.editing_config.as_mut() {
            cfg.browser
                .remote
                .providers
                .insert("example-provider".to_string(), profile);
            editor.buffer = cfg.to_yaml().expect("yaml");
        }
    }
    locked_flag
}

fn wait_for_texts(
    ctx: &egui::Context,
    app: &mut crate::app::HorizonApp,
    viewport: [f32; 2],
    first: &str,
    second: &str,
    failure: &str,
) -> egui::FullOutput {
    use std::time::{Duration, Instant};

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let output = window_frame(ctx, app, viewport, Vec::new());
        if find_text(&output, first).is_some() && find_text(&output, second).is_some() {
            return output;
        }
        assert!(Instant::now() < deadline, "{failure}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn locked_os_store_shows_unlock_control_fits_narrow_layout_and_recovers_readiness_on_click() {
    use std::sync::atomic::Ordering;

    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;
    let locked_flag = seed_locked_os_store(&mut app);
    let viewport = [2200.0_f32, 1600.0];

    let locked_output = wait_for_texts(
        &ctx,
        &mut app,
        viewport,
        "Unlock credential store",
        "locked",
        "locked state and unlock button never appeared",
    );
    assert!(
        find_text(&locked_output, "Locked").is_some(),
        "store card should show Locked badge"
    );
    assert!(
        find_text(&locked_output, "Collection `login` is locked.").is_some(),
        "store card should name the locked login collection"
    );

    // Narrow 800x600 viewport must render the unlock row without horizontal overflow.
    let narrow = [800.0_f32, 600.0];
    let _ = window_frame(&ctx, &mut app, narrow, Vec::new());
    let narrow_output = window_frame(&ctx, &mut app, narrow, Vec::new());
    let panel_rect = app.settings.as_ref().and_then(|e| e.panel_rect).expect("panel_rect");
    for (text, rect) in painted_texts(&narrow_output) {
        if rect.min.x >= panel_rect.min.x && rect.min.y > panel_rect.min.y + 120.0 {
            assert!(
                rect.max.x <= panel_rect.max.x + 1.0,
                "narrow locked Settings > Browsers overflowed for {text:?} ({} > {})",
                rect.max.x,
                panel_rect.max.x
            );
        }
    }

    // Return to wide viewport and click Unlock credential store.
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let wide_locked = window_frame(&ctx, &mut app, viewport, Vec::new());
    let unlock_btn = find_text(&wide_locked, "Unlock credential store").expect("unlock button");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(unlock_btn.center()));

    let unlocked_output = wait_for_texts(
        &ctx,
        &mut app,
        viewport,
        "Available",
        "present",
        "unlock did not restore present readiness",
    );
    assert!(find_text(&unlocked_output, "Unlock credential store").is_none());
    assert!(find_text(&unlocked_output, "Unlocked OS credential store collection `login`.").is_some());
    assert!(
        !painted_texts(&unlocked_output)
            .iter()
            .any(|(text, _)| text.contains("tok-en")),
        "secret value must never appear on screen"
    );

    // Relock via NameOwnerChanged: Locked badge returns and stale Unlocked notice disappears.
    locked_flag.store(true, Ordering::SeqCst);
    app.remote_browser_credentials
        .notify_service_owner_changed_for_tests(true);
    let relocked_output = wait_for_texts(
        &ctx,
        &mut app,
        viewport,
        "Unlock credential store",
        "locked",
        "relock did not reappear in Settings",
    );
    assert!(
        find_text(&relocked_output, "Unlocked OS credential store collection `login`.").is_none(),
        "stale Unlocked notice must clear after relock"
    );
}
