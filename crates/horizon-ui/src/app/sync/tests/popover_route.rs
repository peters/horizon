use egui::{Context, Key, Pos2, RawInput, Rect, Vec2};
use horizon_core::{SavedHome, SyncMode, SyncRole};

use super::super::ui::popover::{SyncPopoverRoute, SyncPopoverRouteInput, SyncPopoverView, resolve_popover_route};
use crate::app::test_support::test_app;

#[test]
fn resolve_popover_route_defaults_to_advanced_when_guided_setup_is_off() {
    let views = [
        SyncPopoverView::Auto,
        SyncPopoverView::ChooseRole,
        SyncPopoverView::Home,
        SyncPopoverView::ConnectHome,
        SyncPopoverView::ConnectedAway,
        SyncPopoverView::Advanced,
    ];
    for requested in views {
        for (home_mode_active, has_saved_homes, away_connected, legacy_hub_configured) in [
            (false, false, false, false),
            (true, false, false, false),
            (false, true, true, false),
            (false, false, false, true),
        ] {
            let route = resolve_popover_route(SyncPopoverRouteInput {
                guided_setup: false,
                requested,
                home_mode_active,
                has_saved_homes,
                away_connected,
                legacy_hub_configured,
            });
            assert_eq!(route, SyncPopoverRoute::Advanced);
        }
    }
}

#[test]
fn resolve_popover_route_selects_guided_views_and_preserves_explicit_or_legacy_advanced() {
    let auto_input = |home_mode_active, has_saved_homes, away_connected, legacy_hub_configured| SyncPopoverRouteInput {
        guided_setup: true,
        requested: SyncPopoverView::Auto,
        home_mode_active,
        has_saved_homes,
        away_connected,
        legacy_hub_configured,
    };
    assert_eq!(
        resolve_popover_route(auto_input(false, false, false, false)),
        SyncPopoverRoute::ChooseRole
    );
    assert_eq!(
        resolve_popover_route(auto_input(true, false, false, true)),
        SyncPopoverRoute::Home
    );
    assert_eq!(
        resolve_popover_route(auto_input(false, true, false, true)),
        SyncPopoverRoute::ConnectedAway
    );
    assert_eq!(
        resolve_popover_route(auto_input(false, false, true, false)),
        SyncPopoverRoute::ConnectedAway
    );
    assert_eq!(
        resolve_popover_route(auto_input(false, false, false, true)),
        SyncPopoverRoute::Advanced
    );

    let explicit_cases = [
        (SyncPopoverView::ChooseRole, SyncPopoverRoute::ChooseRole),
        (SyncPopoverView::Home, SyncPopoverRoute::Home),
        (SyncPopoverView::ConnectHome, SyncPopoverRoute::ConnectHome),
        (SyncPopoverView::ConnectedAway, SyncPopoverRoute::ConnectedAway),
        (SyncPopoverView::Advanced, SyncPopoverRoute::Advanced),
    ];
    for (requested, expected) in explicit_cases {
        let route = resolve_popover_route(SyncPopoverRouteInput {
            guided_setup: true,
            requested,
            home_mode_active: false,
            has_saved_homes: true,
            away_connected: true,
            legacy_hub_configured: true,
        });
        assert_eq!(route, expected);
    }
    assert_eq!(
        resolve_popover_route(SyncPopoverRouteInput {
            guided_setup: true,
            requested: SyncPopoverView::ChooseRole,
            home_mode_active: true,
            ..SyncPopoverRouteInput::default()
        }),
        SyncPopoverRoute::Home
    );
}

#[test]
fn idle_popover_renders_without_spawning_sync_threads_or_writing_sync_files() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    app.sync.cfg_gen.0 = tmp.path().join(".horizon");

    assert_eq!(
        resolve_popover_route(app.sync_popover_route_input()),
        SyncPopoverRoute::ChooseRole
    );

    app.sync.flags[3] = true;
    assert!(!app.poll_sync(&ctx, false));

    let raw = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1_280.0, 800.0))),
        ..Default::default()
    };
    let mut out = ctx.run_ui(raw, |ui| {
        app.render_toolbar(ui.ctx());
        app.render_sync_popover(ui.ctx());
    });
    out.textures_delta.clear();

    assert!(app.sync.worker.0.is_none());
    assert!(app.sync.pub_sub.0.is_none() && app.sync.pub_sub.1.is_none());
    let has_sync_files = std::fs::read_dir(&app.sync.cfg_gen.0)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| entry.file_name().to_string_lossy().starts_with("sync-"));
    assert!(!has_sync_files);

    app.sync.draft.popover_view = SyncPopoverView::Advanced;
    assert_eq!(
        resolve_popover_route(app.sync_popover_route_input()),
        SyncPopoverRoute::Advanced
    );

    let esc = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1_280.0, 800.0))),
        events: vec![egui::Event::Key {
            key: Key::Escape,
            physical_key: Some(Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        ..Default::default()
    };
    let mut esc_out = ctx.run_ui(esc, |ui| {
        app.render_sync_popover(ui.ctx());
    });
    esc_out.textures_delta.clear();
    assert!(!app.sync.flags[3]);
    assert_eq!(app.sync.draft.popover_view, SyncPopoverView::Auto);
}

#[test]
fn app_popover_route_input_reflects_guided_setup_mode_homes_and_legacy_hub() {
    let (_tmp, mut app) = test_app();
    assert!(app.template_config.sync.guided_setup);
    assert_eq!(
        resolve_popover_route(app.sync_popover_route_input()),
        SyncPopoverRoute::ChooseRole
    );

    app.template_config.sync.guided_setup = false;
    assert_eq!(
        resolve_popover_route(app.sync_popover_route_input()),
        SyncPopoverRoute::Advanced
    );

    app.template_config.sync.guided_setup = true;
    assert_eq!(
        resolve_popover_route(app.sync_popover_route_input()),
        SyncPopoverRoute::ChooseRole
    );

    app.template_config.sync.hub_url = "ws://127.0.0.1:8787/sync".into();
    assert_eq!(
        resolve_popover_route(app.sync_popover_route_input()),
        SyncPopoverRoute::Advanced
    );

    app.template_config.sync.mode = SyncMode::Home;
    assert_eq!(
        resolve_popover_route(app.sync_popover_route_input()),
        SyncPopoverRoute::Home
    );

    app.template_config.sync.hub_url.clear();
    app.template_config
        .sync
        .upsert_home(SavedHome {
            id: "studio-home".into(),
            name: "Studio".into(),
            address: "100.64.0.10:8787".into(),
            role: SyncRole::Full,
            paired_at_ms: 1_000,
            last_used_ms: 1_500,
        })
        .expect("upsert home");
    assert!(app.template_config.sync.select_active_home("studio-home", 2_000));
    assert_eq!(
        resolve_popover_route(app.sync_popover_route_input()),
        SyncPopoverRoute::ConnectedAway
    );

    app.template_config.sync.guided_setup = false;
    assert_eq!(
        resolve_popover_route(app.sync_popover_route_input()),
        SyncPopoverRoute::Advanced
    );
}
