use horizon_core::sync::{SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig};

use super::*;

fn pair_app(ctx: &Context, app: &mut HorizonApp, home: &SyncHomeService, role: SyncDeviceRole) {
    let port = home.tailnet_state().listen_addrs[0].port();
    let code = home.create_code(role).expect("code");
    let link = PairingLink::new("127.0.0.1", Some(port), code.code()).expect("link");
    app.open_connect_home_view(SyncPopoverView::ChooseRole);
    app.sync.away.draft.pairing_input = Zeroizing::new(format_pairing_link(&link));
    app.sync.away.on_pairing_input_changed();
    app.submit_away_pair(ctx);
    pump_until(ctx, app, "paired with the home", |a| {
        a.template_config.sync.mode == SyncMode::Away && a.sync.is_online()
    });
    app.sync.flags[3] = true;
    app.sync.draft.popover_view = SyncPopoverView::Auto;
}

fn pair_other(home: &SyncHomeService, root: &Path) -> SyncSubscriber {
    let port = home.tailnet_state().listen_addrs[0].port();
    let code = home.create_code(SyncDeviceRole::Full).expect("code");
    let cfg = SyncSubscriberConfig::new(
        &format!("ws://127.0.0.1:{port}/sync"),
        SyncSubscriberAuth::pairing_code(code.code()),
        root.join("other.sqlite"),
        "dev-other",
        "Old computer",
        SyncDeviceRole::Full,
    );
    SyncSubscriber::start(cfg).expect("other device")
}

fn frame_until(ctx: &Context, app: &mut HorizonApp, desc: &str, cond: impl Fn(&str) -> bool) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let _ = app.poll_sync(ctx, false);
        let text = render_sync_frame(ctx, app).join("\n");
        if cond(&text) {
            return text;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {desc}:\n{text}");
        sleep(Duration::from_millis(15));
    }
}

fn setup(root: &Path, app: &mut HorizonApp) -> SyncHomeService {
    let away_root = root.join("away-devices");
    std::fs::create_dir_all(&away_root).expect("away root");
    (app.sync.cfg_gen.0, app.sync.flags[4]) = (away_root, true);
    app.template_config.sync.guided_setup = true;
    start_fast_home(&root.join("home-root"), "studio", "studio")
}

#[test]
fn a3_removes_another_device_of_the_home_after_a_confirmation() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let mut home = setup(tmp.path(), &mut app);
    pair_app(&ctx, &mut app, &home, SyncDeviceRole::Full);
    let _ = frame_until(&ctx, &mut app, "the away popover", |t| t.contains(" · this device"));
    assert!(
        !render_sync_frame(&ctx, &mut app).join("\n").contains("Other devices"),
        "no row without another device"
    );

    let mut other = pair_other(&home, tmp.path());
    let folded = frame_until(&ctx, &mut app, "the row of the other device", |t| {
        t.contains("Other devices")
    });
    assert!(!folded.contains("Old computer"), "the list starts folded");
    click_button_by_text(&ctx, &mut app, "Other devices");
    let open = frame_until(&ctx, &mut app, "the open list", |t| t.contains("Old computer"));
    assert!(open.contains("Full access · ") && !open.contains("Remove Old computer?"));

    click_button_by_text(&ctx, &mut app, "Remove");
    let asks = frame_until(&ctx, &mut app, "the confirmation", |t| {
        t.contains("Remove Old computer?")
    });
    assert!(asks.contains("It loses access to studio at once."));
    click_button_by_text(&ctx, &mut app, "Cancel");
    let _ = frame_until(&ctx, &mut app, "no confirmation", |t| {
        !t.contains("Remove Old computer?")
    });
    assert!(
        home.devices()
            .expect("devices")
            .iter()
            .any(|d| d.device_id == "dev-other")
    );

    click_button_by_text(&ctx, &mut app, "Remove");
    let _ = frame_until(&ctx, &mut app, "the confirmation", |t| t.contains("Remove device"));
    click_button_by_text(&ctx, &mut app, "Remove device");
    let _ = frame_until(&ctx, &mut app, "no other device", |t| !t.contains("Other devices"));
    assert!(
        !home
            .devices()
            .expect("devices")
            .iter()
            .any(|d| d.device_id == "dev-other")
    );
    assert!(app.sync.is_online(), "this device stays connected");

    assert!(other.shutdown(Duration::from_secs(2)));
    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
    home.stop(Duration::from_millis(1_500));
}

#[test]
fn a3_shows_no_other_devices_with_view_and_approve_access() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let mut home = setup(tmp.path(), &mut app);
    let mut other = pair_other(&home, tmp.path());
    pair_app(&ctx, &mut app, &home, SyncDeviceRole::ViewAndApprove);
    let _ = frame_until(&ctx, &mut app, "the away popover", |t| t.contains(" · this device"));
    let sub = app.sync.pub_sub.1.as_ref().expect("subscriber");
    assert_eq!(sub.paired_devices(), None, "the home does not offer the list");

    assert!(other.shutdown(Duration::from_secs(2)));
    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
    home.stop(Duration::from_millis(1_500));
}
