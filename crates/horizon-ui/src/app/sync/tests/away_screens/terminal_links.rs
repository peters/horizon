//! Device Sync links from local and mirrored terminal cells.

use super::*;
use crate::input::GridPoint;
use crate::terminal_widget::{open_terminal_cell, open_terminal_target, take_home_file_click, take_pairing_click};
use horizon_core::{Panel, PanelContent, PanelId, PanelKind, WorkspaceId};

fn terminal_panel(mirror: bool, output: &str) -> Panel {
    let terminal = if mirror {
        Terminal::spawn_synced_mirror(8, 100, 100).0
    } else {
        Terminal::new_static(8, 100, 100, false, &[], false)
    };
    terminal.feed_static_bytes(output.as_bytes());
    Panel::from_content(
        PanelId(1),
        WorkspaceId(1),
        PanelKind::Shell,
        PanelContent::Terminal(terminal),
    )
}

fn click_link(ctx: &Context, app: &mut HorizonApp, mirror: bool, output: &str) {
    let panel = terminal_panel(mirror, output);
    assert!(open_terminal_cell(ctx, &panel, GridPoint { line: 0, column: 15 }));
    assert!(take_home_file_click(ctx).is_none());
    app.poll_sync(ctx, false);
    assert!(take_pairing_click(ctx).is_none());
    assert!(!app.home_file_preview_open());
}

fn link_for(home: &SyncHomeService, role: SyncDeviceRole) -> Zeroizing<String> {
    let code = home.create_code(role).expect("pairing code");
    let port = home.tailnet_state().listen_addrs[0].port();
    let link = PairingLink::new("127.0.0.1", Some(port), code.code()).expect("link");
    Zeroizing::new(format_pairing_link(&link))
}

#[test]
fn terminal_click_pairs_from_idle_and_adds_a_home_from_a_mirror() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    app.sync.away.set_discovered_homes_for_test(Some(Vec::new()));
    let mut first = start_fast_home(&tmp.path().join("first"), "first", "First");
    let mut second = start_fast_home(&tmp.path().join("second"), "second", "Second");
    let (_terms, catalog) = build_home_catalog(&["main"], &[("one", "ws-0", "shell")]);
    first.set_catalog(catalog);
    let (_other_terms, other_catalog) = build_home_catalog(&["other"], &[("two", "ws-0", "shell")]);
    second.set_catalog(other_catalog);
    let first_link = link_for(&first, SyncDeviceRole::Full);
    click_link(&ctx, &mut app, false, &first_link);
    pump_until(&ctx, &mut app, "first home", |a| {
        a.sync.is_online() && a.sync.panels.contains_key(&("first".into(), "one".into()))
    });
    let first_id = app.template_config.sync.active_home_id.clone().expect("first home");
    let root = app.session_store.home().root().to_owned();
    pump_until(&ctx, &mut app, "first token", |_| {
        Config::read_home_sync_token(&root, &first_id).ok().flatten().is_some()
    });
    assert!(app.sync.away.draft.pairing_input.is_empty());
    assert!(!app.sync.flags[3]);

    // Replacing an existing pairing takes a separate confirmation.
    click_link(&ctx, &mut app, true, &first_link);
    assert!(app.sync.flags[3] && app.sync.away.pending_pair.is_none() && app.sync.is_online());
    assert!(app.sync.away.can_submit_pair());
    app.close_sync_popover_for_test();

    let expired = link_for(&second, SyncDeviceRole::Full);
    let fresh = link_for(&second, SyncDeviceRole::ViewAndApprove);
    click_link(&ctx, &mut app, true, &expired);
    pump_until(&ctx, &mut app, "refusal and reconnect to first home", |a| {
        a.sync.away.draft.form_error.is_some()
            && a.sync.is_online()
            && a.sync.panels.contains_key(&("first".into(), "one".into()))
    });
    assert_eq!(app.template_config.sync.homes.len(), 1);
    assert!(app.sync.away.draft.pairing_input.is_empty());
    app.close_sync_popover_for_test();

    let (release, hold) = std::sync::mpsc::channel();
    assert!(app.sync.send_op(None, super::super::super::CtrlOp::HoldUntil(hold)));
    click_link(&ctx, &mut app, true, &fresh);
    let generation = app.sync.cfg_gen.2;
    click_link(&ctx, &mut app, true, &fresh);
    assert_eq!(
        app.sync.cfg_gen.2, generation,
        "a second click must not restart pairing"
    );
    release.send(()).expect("release worker");
    pump_until(&ctx, &mut app, "second home", |a| {
        a.sync.is_online() && a.sync.panels.contains_key(&("second".into(), "two".into()))
    });
    assert_eq!(app.template_config.sync.homes.len(), 2);
    assert_eq!(
        app.template_config.sync.active_home().map(|h| h.role),
        Some(SyncRole::ViewAndApprove)
    );
    assert!(Config::read_home_sync_token(&root, &first_id).expect("read").is_some());
    assert!(!app.sync.flags[3]);
    app.shutdown_sync_for_test();
    first.stop(Duration::from_secs(2));
    second.stop(Duration::from_secs(2));
}

#[test]
fn terminal_click_rejects_malformed_links_without_pairing_or_sending_a_path() {
    for link in [
        "horizon://pair?home=studio&code=wrong",
        "horizon:/pair?home=studio&code=ABCD-2345",
        "//pair?home=studio&code=ABCD-2345",
        "horizon://pair?home=studio&code=ABCD-2345&home=other",
        "horizon://pair?home=studio&code=ABCD-2345#fragment",
        "horizon://other?home=studio&code=ABCD-2345",
    ] {
        let ctx = Context::default();
        let (_tmp, mut app) = test_app();
        app.sync.away.set_discovered_homes_for_test(Some(Vec::new()));
        click_link(&ctx, &mut app, true, link);
        assert!(app.sync.flags[3] && app.sync.away.pending_pair.is_none());
        assert!(app.sync.worker.0.is_none());
        assert!(!app.sync.away.can_submit_pair());
        let shown = render_sync_frame(&ctx, &mut app).join("\n");
        assert!(shown.contains("Invalid pairing link") && !shown.contains("ABCD-2345"));
    }
}

#[test]
fn a_label_or_encoded_address_needs_confirmation_and_keeps_the_exact_destination() {
    for mirror in [false, true] {
        let ctx = Context::default();
        let (_tmp, mut app) = test_app();
        let link = "horizon://pair?home=[::1]:9443&code=ABCD-2345";
        let panel = terminal_panel(mirror, "unrelated label");
        open_terminal_target(&ctx, &panel, link);
        app.poll_sync(&ctx, false);
        assert!(app.sync.flags[3] && app.sync.away.pending_pair.is_none());
        assert_eq!(app.sync.draft.popover_view, SyncPopoverView::ConnectHome);
        assert_eq!(app.sync.away.draft.manual_address, "[::1]:9443");
        assert!(app.sync.away.can_submit_pair());
        app.close_sync_popover_for_test();
        assert!(app.sync.away.draft.pairing_input.is_empty());

        let labeled = format!("\x1b]8;;{link}\x07{link}\x1b]8;;\x07");
        click_link(&ctx, &mut app, mirror, &labeled);
        assert!(app.sync.away.pending_pair.is_none() && app.sync.away.can_submit_pair());
        app.close_sync_popover_for_test();

        click_link(
            &ctx,
            &mut app,
            mirror,
            "horizon://pair?home=box%2Eexample&code=ABCD-2345",
        );
        app.sync.away.set_discovered_homes_for_test(Some(vec![mk_discovered(
            "other",
            "other.example",
            8787,
            "127.0.0.1:8787",
        )]));
        assert!(app.sync.away.draft.use_manual_address);
        assert_eq!(app.sync.away.draft.manual_address, "box.example");
        assert!(app.sync.away.pending_pair.is_none() && app.sync.worker.0.is_none());
    }
}

#[test]
fn terminal_click_checks_capacity_before_it_spends_the_code() {
    use horizon_core::sync::MAX_SAVED_HOMES;

    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    app.sync.away.set_discovered_homes_for_test(Some(Vec::new()));
    for index in 0..MAX_SAVED_HOMES {
        let address = format!("studio-{index}");
        app.template_config.sync.homes.push(SavedHome {
            id: SavedHome::id_for_address(&address).expect("id"),
            name: address.clone(),
            address,
            role: SyncRole::Full,
            paired_at_ms: 0,
            last_used_ms: 0,
        });
    }
    click_link(&ctx, &mut app, false, "horizon://pair?home=another&code=ABCD-2345");
    assert!(
        app.sync
            .away
            .draft
            .form_error
            .as_deref()
            .is_some_and(|msg| msg.contains("full"))
    );
    assert!(app.sync.worker.0.is_none() && app.sync.away.draft.pairing_input.is_empty());
    assert_eq!(app.template_config.sync.homes.len(), MAX_SAVED_HOMES);
}

#[test]
fn terminal_click_respects_the_local_home_busy_controller_and_advanced_setup() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    for (mode, busy, guided) in [
        (SyncMode::Home, false, true),
        (SyncMode::Off, true, true),
        (SyncMode::Off, false, false),
    ] {
        app.template_config.sync.mode = mode;
        app.template_config.sync.guided_setup = guided;
        app.sync.flags[0] = busy;
        app.sync.notice = None;
        open_terminal_target(
            &ctx,
            &terminal_panel(false, ""),
            "horizon://pair?home=studio&code=ABCD-2345",
        );
        app.poll_terminal_pairing_link(&ctx);
        assert_eq!(app.template_config.sync.mode, mode);
        assert!(app.sync.notice.is_some() && app.sync.away.pending_pair.is_none());
        assert!(!app.sync.flags[3] && app.sync.worker.0.is_none());
    }
}
