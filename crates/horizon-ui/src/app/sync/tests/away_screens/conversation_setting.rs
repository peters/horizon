use super::{pump_until, start_fast_home};
use std::time::Duration;

use egui::Context;
use horizon_core::sync::{SyncDeviceRole, SyncMode, SyncSubscriber};
use zeroize::Zeroizing;

use super::super::super::ui::popover::SyncPopoverView;
use crate::app::HorizonApp;
use crate::app::test_support::test_app;

fn hub_sends_conversations_and_pictures(app: &HorizonApp) -> Option<(bool, bool)> {
    app.sync
        .subscriber()
        .filter(|sub| SyncSubscriber::is_online(sub))
        .map(|sub| {
            (
                sub.hub_supports_conversation(),
                sub.hub_supports_conversation_pictures(),
            )
        })
}

#[test]
fn a_change_of_the_conversation_setting_connects_again_with_the_new_support() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    (app.sync.cfg_gen.0, app.sync.flags[4]) = (tmp.path().join("away-horizon"), true);
    app.template_config.sync.guided_setup = true;
    app.template_config.features.conversation_view = false;

    let mut home = start_fast_home(&tmp.path().join("home-root"), "home-alpha", "home-alpha");
    app.open_connect_home_view(SyncPopoverView::ChooseRole);
    app.sync.away.draft.use_manual_address = true;
    app.sync.away.draft.manual_address = home.loopback_ws_url();
    let code = home.create_code(SyncDeviceRole::Full).expect("code");
    app.sync.away.draft.pairing_input = Zeroizing::new(code.code().to_string());
    app.submit_away_pair(&ctx);
    pump_until(&ctx, &mut app, "paired without conversations", |a| {
        a.template_config.sync.mode == SyncMode::Away
            && a.sync.away.pending_pair.is_none()
            && hub_sends_conversations_and_pictures(a) == Some((false, false))
    });

    app.template_config.features.conversation_view = true;
    pump_until(&ctx, &mut app, "connected with conversations and pictures", |a| {
        hub_sends_conversations_and_pictures(a) == Some((true, true))
    });

    let settled = app.sync.cfg_gen.2;
    app.template_config.features.zoom_text_boost = !app.template_config.features.zoom_text_boost;
    let _ = app.poll_sync(&ctx, false);
    assert_eq!(app.sync.cfg_gen.2, settled, "an unrelated setting keeps the connection");

    app.template_config.features.conversation_view = false;
    pump_until(&ctx, &mut app, "connected without conversations", |a| {
        hub_sends_conversations_and_pictures(a) == Some((false, false))
    });

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
    home.stop(Duration::from_millis(1_500));
}
