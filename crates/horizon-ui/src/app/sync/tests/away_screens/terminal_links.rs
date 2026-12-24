//! Device Sync links from local and mirrored terminal cells.

use super::*;
use crate::app::test_support::raw_input;
use crate::terminal_widget::{open_terminal_target, take_home_file_click, take_pairing_click};
use crate::test_egui::DiscardTextures;
use horizon_core::{Panel, PanelContent, PanelId, PanelKind, WorkspaceId};
use horizon_netsim::{LinkProxy, NetworkProfile, ProfileName, ProxyConfig};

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
    let target = panel
        .terminal()
        .and_then(|term| term.clickable_at_point(0, 15))
        .expect("clickable target");
    open_terminal_target(ctx, &panel, &target);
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
fn terminal_click_confirms_before_pairing_from_idle_or_a_mirror() {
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
    assert!(app.sync.away.pending_pair.is_none() && app.sync.worker.0.is_none());
    let shown = render_sync_frame(&ctx, &mut app).join("\n");
    assert!(shown.contains("Pair with this home?") && shown.contains("Pair & Connect") && shown.contains("Cancel"));
    assert!(!shown.contains(first_link.rsplit('=').next().expect("code")));
    app.submit_away_pair(&ctx);
    pump_until(&ctx, &mut app, "first home", |a| {
        a.sync.is_online() && a.sync.panels.contains_key(&("first".into(), "one".into()))
    });
    let ws = app.board.active_workspace.expect("first home workspace");
    let (pos, size) = app.workspace_focus_frame(ws).expect("frame");
    let canvas = app.canvas_rect(&ctx);
    let bounds = Rect::from_min_size(app.canvas_to_screen(canvas, pos), app.canvas_size_to_screen(size));
    assert!(
        canvas.contains_rect(bounds),
        "first workspace {bounds:?} must fit in {canvas:?}"
    );
    let first_id = app.template_config.sync.active_home_id.clone().expect("first home");
    let root = app.session_store.home().root().to_owned();
    pump_until(&ctx, &mut app, "first token", |_| {
        Config::read_home_sync_token(&root, &first_id).ok().flatten().is_some()
    });
    assert!(app.sync.away.draft.pairing_input.is_empty());
    assert!(!app.sync.flags[3]);

    // A saved address explains that the access will be replaced.
    click_link(&ctx, &mut app, true, &first_link);
    assert!(app.sync.flags[3] && app.sync.away.pending_pair.is_none() && app.sync.is_online());
    assert!(app.sync.away.can_submit_pair());
    assert!(
        render_sync_frame(&ctx, &mut app)
            .join("\n")
            .contains("Pair with this home again?")
    );
    app.close_sync_popover_for_test();

    let expired = link_for(&second, SyncDeviceRole::Full);
    let fresh = link_for(&second, SyncDeviceRole::ViewAndApprove);
    click_link(&ctx, &mut app, true, &expired);
    app.submit_away_pair(&ctx);
    pump_until(&ctx, &mut app, "refusal and reconnect to first home", |a| {
        a.sync.away.draft.form_error.is_some()
            && a.sync.is_online()
            && a.sync.panels.contains_key(&("first".into(), "one".into()))
    });
    assert_eq!(app.template_config.sync.homes.len(), 1);
    assert_eq!(app.sync.shown_home_board(), Some("first"));
    assert!(app.paired_home_name().is_none());
    assert!(app.sync.away.draft.pairing_input.is_empty());
    app.close_sync_popover_for_test();

    let (release, hold) = std::sync::mpsc::channel();
    assert!(app.sync.send_op(None, super::super::super::CtrlOp::HoldUntil(hold)));
    click_link(&ctx, &mut app, true, &fresh);
    app.submit_away_pair(&ctx);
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
    assert_eq!(app.sync.shown_home_board(), Some("second"));
    assert!(app.sync.panels.keys().all(|(id, _)| id == "second"));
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
        assert!(app.sync.away.draft.use_manual_address && app.sync.away.draft.reviewing_link);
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

#[test]
fn pasted_link_selects_its_live_empty_board_and_hides_local_work() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let local = app.board.create_workspace("Private notes");
    let mut garden = start_fast_home(&tmp.path().join("garden"), "garden", "Garden");
    garden.set_catalog(build_home_catalog(&[], &[]).1);
    app.sync.away.set_discovered_homes_for_test(Some(Vec::new()));
    app.open_connect_home_view(SyncPopoverView::ChooseRole);
    app.sync.show_view_and_approve_notice();
    app.sync.away.draft.pairing_input = link_for(&garden, SyncDeviceRole::Full);
    app.sync.away.on_pairing_input_changed();
    app.submit_away_pair(&ctx);
    pump_until(&ctx, &mut app, "live garden", |a| {
        a.sync.is_online()
            && a.sync.home_board_is_live("garden")
            && a.sync.away.pending_pair.is_none()
            && a.sync.flags[1]
    });
    assert_eq!(app.sync.shown_home_board(), Some("garden"));
    assert_eq!(app.paired_home_name(), Some("Garden"));
    render_with_input(&mut app, &ctx, vec![]);
    let out = render_with_input(&mut app, &ctx, vec![]);
    assert!(collect_rendered_texts(&out).join("\n").contains("Connected to Garden"));
    let connected = Instant::now();
    app.update_pairing_confirmation(&ctx, connected + Duration::from_secs(3));
    assert_eq!(app.paired_home_name(), Some("Garden"));
    app.update_pairing_confirmation(&ctx, connected + Duration::from_secs(5));
    assert!(app.paired_home_name().is_none());
    assert!(!app.is_workspace_visible_in_board_mode(local));
    assert!(matches!(
        app.welcome_target(),
        Some(crate::app::welcome::WelcomeTarget::Home { node_id: "garden", .. })
    ));
    app.shutdown_sync_for_test();
    garden.stop(Duration::from_secs(2));
}

#[test]
fn pairing_over_a_weak_link_replaces_the_address_with_the_name_of_the_home() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let mut garden = start_fast_home(&tmp.path().join("garden"), "garden", "Garden");
    garden.set_catalog(build_home_catalog(&[], &[]).1);
    let target = garden.tailnet_state().listen_addrs[0];
    // An answer takes 400 ms, which is more than the name probe waits.
    let profile = NetworkProfile {
        delay_ms: 200,
        ..ProfileName::Clean.profile()
    };
    let link = LinkProxy::start(ProxyConfig::for_target(target, profile)).expect("weak link");
    let code = garden.create_code(SyncDeviceRole::Full).expect("pairing code");
    let pairing = PairingLink::new("127.0.0.1", Some(link.local_addr().port()), code.code()).expect("link");
    app.sync.away.set_discovered_homes_for_test(Some(Vec::new()));
    app.open_connect_home_view(SyncPopoverView::ChooseRole);
    app.sync.away.draft.pairing_input = Zeroizing::new(format_pairing_link(&pairing));
    app.sync.away.on_pairing_input_changed();
    app.submit_away_pair(&ctx);
    pump_until(&ctx, &mut app, "the name of the home", |a| {
        let home = a.template_config.sync.active_home();
        home.is_some_and(|home| home.name == "Garden")
    });
    app.shutdown_sync_for_test();
    garden.stop(Duration::from_secs(2));
}

#[test]
fn pasted_link_keeps_its_endpoint_when_discovery_refreshes() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    app.sync.away.set_discovered_homes_for_test(Some(vec![mk_discovered(
        "Studio",
        "studio.test",
        8787,
        "127.0.0.1:8787",
    )]));
    app.open_connect_home_view(SyncPopoverView::ChooseRole);
    app.sync.away.draft.pairing_input = Zeroizing::new("horizon://pair?home=studio.test:8787&code=ABCD-2345".into());
    app.sync.away.on_pairing_input_changed();
    app.sync.away.set_discovered_homes_for_test(Some(vec![mk_discovered(
        "Garden",
        "garden.test",
        8787,
        "127.0.0.2:8787",
    )]));
    assert!(app.sync.away.can_submit_pair());
    let shown = render_sync_frame(&ctx, &mut app).join("\n");
    assert!(shown.contains("studio.test:8787") && !shown.contains("Garden"));
    assert!(app.sync.worker.0.is_none() && app.sync.away.pending_pair.is_none());
}

fn render_with_input(app: &mut HorizonApp, ctx: &Context, events: Vec<egui::Event>) -> FullOutput {
    let mut raw = raw_input([800.0, 600.0], None);
    raw.events = events;
    ctx.run_ui(raw, |ui| {
        app.render_toolbar(ui.ctx());
        app.render_sync_popover(ui.ctx());
        app.render_sync_notice(ui.ctx());
    })
    .discard_textures()
}

fn press(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

#[test]
fn paste_replaces_partial_input_and_escape_discards_the_invitation() {
    for address in ["studio.test", "[::1]:9443", "workshop%2Etest:8181"] {
        let ctx = Context::default();
        let (_tmp, mut app) = test_app();
        app.open_connect_home_view(SyncPopoverView::ChooseRole);
        app.sync.away.set_discovered_homes_for_test(Some(Vec::new()));
        app.sync.show_view_and_approve_notice();
        app.sync.away.draft.pairing_input = Zeroizing::new("OLD".into());
        render_with_input(&mut app, &ctx, vec![]);
        ctx.memory_mut(|m| m.request_focus(egui::Id::unique("sync_a1_pairing_input")));
        let link = format!("  HORIZON://PAIR?code=ABCD-2345&home={address}  \n");
        let out = render_with_input(&mut app, &ctx, vec![egui::Event::Paste(link), press(egui::Key::Enter)]);
        let text = collect_rendered_texts(&out).join("\n");
        assert!(!text.contains("ABCD-2345"));
        assert!(app.sync.away.draft.reviewing_link && app.sync.away.can_submit_pair());
        assert_eq!(app.sync.away.draft.manual_address, address.replace("%2E", "."));
        assert!(
            app.sync.worker.0.is_none(),
            "a paste plus Enter must wait for confirmation"
        );
        let review = render_with_input(&mut app, &ctx, vec![]);
        let visible = collect_rendered_texts(&review).join("\n");
        assert!(visible.contains("Pair with this home?") && !visible.contains("Dismiss"));
        render_with_input(&mut app, &ctx, vec![press(egui::Key::Escape)]);
        let board = render_with_input(&mut app, &ctx, vec![]);
        assert!(collect_rendered_texts(&board).join("\n").contains("Dismiss"));
        assert!(app.sync.away.draft.pairing_input.is_empty() && !app.sync.flags[3]);
        assert!(!app.sync.away.draft.reviewing_link);
        assert!(app.sync.worker.0.is_none() && app.template_config.sync.homes.is_empty());
    }
}

#[test]
fn invalid_paste_consumes_neither_the_old_code_nor_a_new_one() {
    let ctx = Context::default();
    let (_tmp, mut app) = test_app();
    app.sync.away.set_discovered_homes_for_test(Some(Vec::new()));
    app.open_connect_home_view(SyncPopoverView::ChooseRole);
    render_with_input(&mut app, &ctx, vec![]);
    ctx.memory_mut(|m| m.request_focus(egui::Id::unique("sync_a1_pairing_input")));
    app.sync.away.draft.pairing_input = Zeroizing::new("WXYZ-6789".into());
    let link = "horizon://pair?home=studio&code=ABCD-2345&home=other";
    let out = render_with_input(&mut app, &ctx, vec![egui::Event::Paste(link.into())]);
    let text = collect_rendered_texts(&out).join("\n");
    assert!(text.contains("Invalid pairing link") && !text.contains("ABCD-2345") && !text.contains("WXYZ"));
    assert!(app.sync.away.draft.pairing_input.is_empty() && !app.sync.away.can_submit_pair());
    assert!(app.sync.worker.0.is_none());
}

#[test]
fn no_green_confirmation_when_the_home_token_cannot_be_saved() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    app.sync.away.set_discovered_homes_for_test(Some(Vec::new()));
    let mut garden = start_fast_home(&tmp.path().join("garden"), "garden", "Garden");
    let id = SavedHome::id_for_address(&garden.loopback_ws_url()).expect("id");
    let file = Config::sync_home_token_filename(&id).expect("token file");
    std::fs::create_dir_all(app.session_store.home().root().join(file)).expect("block token path");
    let link = link_for(&garden, SyncDeviceRole::Full);
    click_link(&ctx, &mut app, false, &link);
    app.submit_away_pair(&ctx);
    pump_until(&ctx, &mut app, "token write failure", |a| {
        assert!(a.paired_home_name().is_none());
        a.sync.status_error.is_some() && a.sync.away.pending_pair.is_none() && a.sync.is_online()
    });
    assert!(app.sync.away.confirmation.is_none());
    app.shutdown_sync_for_test();
    garden.stop(Duration::from_secs(2));
}

#[test]
fn pairing_again_uses_the_new_role_once_and_leaving_the_board_clears_the_message() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    app.sync.away.set_discovered_homes_for_test(Some(Vec::new()));
    let local = app.board.create_workspace("Local");
    let mut study = start_fast_home(&tmp.path().join("study"), "study", "Study");
    let (_terms, catalog) = build_home_catalog(&["Notes"], &[("one", "ws-0", "shell")]);
    study.set_catalog(catalog);
    for role in [SyncDeviceRole::ViewAndApprove, SyncDeviceRole::Full] {
        let link = link_for(&study, role);
        click_link(&ctx, &mut app, false, &link);
        assert!(app.sync.away.pending_pair.is_none() && app.sync.away.draft.reviewing_link);
        app.submit_away_pair(&ctx);
        pump_until(&ctx, &mut app, "Study confirmation", |a| {
            a.paired_home_name() == Some("Study")
        });
        assert_eq!(app.sync.shown_home_board(), Some("study"));
        assert!(app.sync.home_node_reachable("study"));
        assert_eq!(app.template_config.sync.homes.len(), 1);
        assert_eq!(app.template_config.sync.homes[0].role, SyncRole::from_device_role(role));
        app.switch_board_view_mode(&ctx, BoardViewMode::Local);
        app.poll_sync(&ctx, false);
        assert!(app.paired_home_name().is_none() && app.sync.is_local_board_mode());
        assert!(app.is_workspace_visible_in_board_mode(local));
    }
    app.shutdown_sync_for_test();
    study.stop(Duration::from_secs(2));
}

#[test]
fn pairing_feedback_fits_beside_the_sidebar_with_a_long_home_name() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    app.sidebar_visible = true;
    let name = "Workshop".repeat(16);
    let mut home = start_fast_home(&tmp.path().join("long"), "long", &name);
    home.set_catalog(build_home_catalog(&[], &[]).1);
    click_link(&ctx, &mut app, false, &link_for(&home, SyncDeviceRole::Full));
    app.submit_away_pair(&ctx);
    pump_until(&ctx, &mut app, "long home name", |a| {
        a.paired_home_name() == Some(name.as_str())
    });
    for success in [true, false] {
        if !success {
            app.sync.show_view_and_approve_notice();
        }
        render_with_input(&mut app, &ctx, vec![]);
        let out = render_with_input(&mut app, &ctx, vec![]);
        let text = collect_rendered_texts(&out).join("\n");
        assert!(text.contains("Dismiss"));
        if success {
            assert!(text.contains(&format!("Connected to {name}")));
        }
        let card = ctx
            .memory(|m| m.area_rect(egui::Id::unique("sync_input_notice")))
            .expect("notice");
        let canvas = app.canvas_rect(&ctx);
        assert!(canvas.contains_rect(card), "notice {card:?} must fit in {canvas:?}");
    }
    app.shutdown_sync_for_test();
    home.stop(Duration::from_secs(2));
}
