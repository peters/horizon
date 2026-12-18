//! The document retained by a mirror should also be the one visible during a network break.

use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_netsim::{LinkProxy, ProfileName, ProxyConfig};

use super::super::{
    AwayMirrorFixture, TURNS, build_synthetic_claude_history, collect_output_texts, setup_away_via, step_panels_only,
};
use super::{read_older_message, snapshot, view};
use crate::conversation_view::ConversationView;

fn visible_history(fx: &mut AwayMirrorFixture) -> Vec<String> {
    collect_output_texts(&step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new()))
        .into_iter()
        .filter(|text| text.contains("Basin harbour-"))
        .collect()
}

fn interrupt(fx: &AwayMirrorFixture, link: &LinkProxy) {
    // Stopping the home can publish a final offline board before the subscriber disconnects.
    link.set_blackout(true);
    let sub = fx.app.sync.subscriber().expect("subscriber");
    let deadline = Instant::now() + Duration::from_secs(10);
    while sub.hub_supports_conversation() || sub.is_online() {
        assert!(Instant::now() < deadline, "subscriber must observe the break");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn sync_offline_reader_keeps_the_painted_older_page_until_unsubscribed() {
    let mut link = None;
    let mut fx = setup_away_via(build_synthetic_claude_history("harbour", 1, TURNS), |home| {
        let url = home.loopback_ws_url();
        let target = url
            .strip_prefix("ws://")
            .and_then(|addr| addr.strip_suffix("/sync"))
            .and_then(|addr| addr.parse().ok())
            .expect("home loopback address");
        let proxy = LinkProxy::start(ProxyConfig::for_target(target, ProfileName::Clean.profile())).expect("test link");
        let endpoint = format!("ws://{}/sync", proxy.local_addr());
        link = Some(proxy);
        endpoint
    });
    let link = link.expect("subscriber link");
    read_older_message(&mut fx, 2);
    let shown = visible_history(&mut fx);
    assert!(!shown.is_empty(), "expected visible lines in the older page");
    // A second view saw identical text, but never painted the retained page.
    let mut other = ConversationView::new(0);
    let mut copy = snapshot(&fx);
    let page = Arc::new(copy.history_document.as_deref().expect("older page").clone());
    copy.history_document = Some(Arc::clone(&page));
    other.note_painted_history(fx.app.sync.subscriber().expect("subscriber"), Some(&copy), &page);

    interrupt(&fx, &link);
    assert!(snapshot(&fx).history_document.is_some());
    for _ in 0..5 {
        assert_eq!(visible_history(&mut fx), shown, "offline frame replaced the page");
    }

    let tabs = fx
        .app
        .panel_snapshot(fx.mirror_id, fx.ctx.content_rect())
        .expect("visible panel");
    assert_eq!(tabs.view_toggle, Some((horizon_core::PanelView::Conversation, None)));
    let sub = fx.app.sync.subscriber().expect("subscriber");
    assert!(
        view(&fx)
            .disconnected_history(sub, "home-paging", "another-panel")
            .is_none()
    );
    assert!(other.disconnected_history(sub, "home-paging", "p-mirror-1").is_none());
    sub.set_conversation_subscriptions(Vec::new());
    assert!(sub.remote_conversation("home-paging", "p-mirror-1").is_none());
    assert_eq!(visible_history(&mut fx), Vec::<String>::new());
}
