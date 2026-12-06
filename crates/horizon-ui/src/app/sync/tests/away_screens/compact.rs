use super::*;

fn click_at(ctx: &Context, app: &mut HorizonApp, pos: Pos2) {
    let mut click = crate::app::test_support::raw_input([1_280.0, 820.0], None);
    click.events = vec![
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
    ];
    let mut step = ctx.run_ui(click, |ui| {
        app.render_toolbar(ui.ctx());
    });
    step.textures_delta.clear();
}

#[test]
fn a3_header_compact_connection_and_close_paths() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let away_root = tmp.path().join("away-compact");
    std::fs::create_dir_all(&away_root).expect("away root");
    (app.sync.cfg_gen.0, app.sync.flags[4]) = (away_root, true);
    app.template_config.sync.guided_setup = true;

    let mut home = start_fast_home(&tmp.path().join("cloud-node-root"), "cloud-node", "cloud-node");
    let (_terms, cat) = build_home_catalog(&["build"], &[("p-1", "ws-0", "shell")]);
    home.set_catalog(cat);
    let port = home.tailnet_state().listen_addrs[0].port();
    let code = home.create_code(SyncDeviceRole::Full).expect("code");
    let link = PairingLink::new("127.0.0.1", Some(port), code.code()).expect("link");

    app.open_connect_home_view(SyncPopoverView::ChooseRole);
    app.sync.away.draft.pairing_input = Zeroizing::new(format_pairing_link(&link));
    app.sync.away.on_pairing_input_changed();
    app.submit_away_pair(&ctx);
    pump_until(&ctx, &mut app, "paired with cloud-node", |a| {
        a.template_config.sync.mode == SyncMode::Away && a.sync.panels.len() == 1
    });

    app.sync.flags[3] = true;
    app.sync.draft.popover_view = SyncPopoverView::Auto;
    let texts = render_sync_frame(&ctx, &mut app);
    let joined = texts.join("\n");
    assert!(!texts.iter().any(|t| t == "Device Sync"), "unexpected title:\n{joined}");
    assert!(
        texts.iter().any(|t| t == "SHOW IN THIS WINDOW"),
        "missing header:\n{joined}"
    );
    assert!(texts.iter().any(|t| t == "Connected"), "missing state pill:\n{joined}");
    assert!(
        texts.iter().any(|t| t == "CONNECTION TO CLOUD-NODE"),
        "missing compact connection header:\n{joined}"
    );
    assert!(texts.iter().any(|t| t == "2m") && texts.iter().any(|t| t == "15m"));
    for gone in ["Hub latency", "2 min ago", "15 min ago", "Now"] {
        assert!(
            !texts.iter().any(|t| t == gone),
            "old graph text {gone:?} in A3:\n{joined}"
        );
    }

    // 1. Escape closes A3 without a close button.
    let mut esc = crate::app::test_support::raw_input([1_280.0, 820.0], None);
    esc.events.push(egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: Some(egui::Key::Escape),
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    let mut out = ctx.run_ui(esc, |ui| {
        app.render_toolbar(ui.ctx());
    });
    out.textures_delta.clear();
    assert!(!app.sync.flags[3], "Escape must close A3");

    // 2. Click outside closes A3.
    app.sync.flags[3] = true;
    let _ = render_sync_frame(&ctx, &mut app);
    assert!(app.sync.flags[3]);
    click_at(&ctx, &mut app, Pos2::new(40.0, 400.0));
    assert!(!app.sync.flags[3], "Click outside must close A3");

    // 3. Click on the toolbar chip closes A3.
    app.sync.flags[3] = true;
    let mut chip_pos = None;
    let raw = crate::app::test_support::raw_input([1_280.0, 820.0], None);
    let mut out = ctx.run_ui(raw, |ui| {
        app.render_toolbar(ui.ctx());
    });
    for clipped in &out.shapes {
        if let Shape::Text(text) = &clipped.shape
            && text.galley.text() == "cloud-node"
            && text.pos.y < 46.0
        {
            chip_pos = Some(text.pos + text.galley.size() * 0.5);
            break;
        }
    }
    out.textures_delta.clear();
    let chip_pos = chip_pos.expect("cloud-node toolbar chip");
    click_at(&ctx, &mut app, chip_pos);
    assert!(!app.sync.flags[3], "Click on toolbar chip must close A3");

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
    home.stop(Duration::from_millis(1_500));
}
