//! A person at the live tail keeps the conversation while the link is down.

use std::time::{Duration, Instant};

use horizon_core::sync::SyncSubscriber;
use horizon_netsim::{LinkProxy, ProfileName, ProxyConfig};

use super::super::{
    AwayMirrorFixture, TURNS, build_synthetic_claude_history, collect_output_texts, setup_away_via, step_panels_only,
};
use super::offline::{interrupt, visible_history};
use super::{snapshot, view, wheel};
use crate::conversation_view::ConversationView;

const SIGN: &str = "Home offline. Check the connection.";

pub(super) fn away_on_a_link() -> (AwayMirrorFixture, LinkProxy) {
    away_with_replay_on_a_link(build_synthetic_claude_history("harbour", 1, TURNS))
}

pub(in super::super) fn away_with_replay_on_a_link(replay: Vec<u8>) -> (AwayMirrorFixture, LinkProxy) {
    let mut link = None;
    let mut fx = setup_away_via(replay, |home| {
        let url = home.loopback_ws_url();
        let target = url
            .strip_prefix("ws://")
            .and_then(|address| address.strip_suffix("/sync"))
            .and_then(|address| address.parse().ok())
            .expect("home loopback address");
        let proxy = LinkProxy::start(ProxyConfig::for_target(target, ProfileName::Clean.profile())).expect("test link");
        let endpoint = format!("ws://{}/sync", proxy.local_addr());
        link = Some(proxy);
        endpoint
    });
    // This fixture paints panels without the frame step that takes the board of the subscriber.
    let board = fx.app.sync.subscriber().and_then(SyncSubscriber::board_summary);
    fx.app.sync.set_cached_summary_for_test(board.expect("board"));
    (fx, link.expect("test link"))
}

pub(super) fn is_conversation(fx: &AwayMirrorFixture) -> bool {
    let sub = fx.app.sync.subscriber().expect("subscriber");
    ConversationView::remote_display(Some(view(fx)), sub, "home-paging", "p-mirror-1").is_some()
}

fn shows_sign(fx: &mut AwayMirrorFixture) -> bool {
    collect_output_texts(&step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new()))
        .iter()
        .any(|text| text == SIGN)
}

/// The list rectangle and the scroll offset: a change of either one moves the text.
pub(super) fn place(fx: &AwayMirrorFixture) -> (egui::Rect, f32) {
    (view(fx).last_scroll_rect(), view(fx).scroll_offset_y())
}

fn assert_kept_through_a_break(fx: &mut AwayMirrorFixture, link: &LinkProxy) {
    let shown = visible_history(fx);
    let before = place(fx);
    let following = view(fx).is_following_tail();
    assert!(!shown.is_empty());
    assert!(!shows_sign(fx));

    interrupt(fx, link);
    for frame in 0..5 {
        assert!(is_conversation(fx), "frame {frame} shows the terminal");
        assert_eq!(visible_history(fx), shown, "frame {frame}");
        assert!(shows_sign(fx), "frame {frame} hides the lost link");
        assert_eq!(place(fx), before, "frame {frame} moved the text");
    }

    link.set_blackout(false);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !fx
        .app
        .sync
        .subscriber()
        .expect("subscriber")
        .hub_supports_conversation()
    {
        assert!(Instant::now() < deadline, "the link must return");
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
        assert_eq!(place(fx), before, "the text moved before the return");
        std::thread::sleep(Duration::from_millis(15));
    }
    // The home answers the new subscription. Paint past that answer.
    for _ in 0..30 {
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
        assert_eq!(place(fx), before, "the return moved the text");
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(visible_history(fx), shown);
    assert_eq!(view(fx).is_following_tail(), following);
    assert!(!shows_sign(fx), "the sign stays after the return");
}

#[test]
fn sync_away_short_break_keeps_the_live_tail_in_the_conversation() {
    let (mut fx, link) = away_on_a_link();
    assert!(view(&fx).is_following_tail());
    assert!(snapshot(&fx).history_document.is_none(), "no older page is loaded");
    // The second break proves that the display after the first return belongs to the new session.
    for _ in 0..2 {
        assert_kept_through_a_break(&mut fx, &link);
    }
}

#[test]
fn sync_away_short_break_keeps_a_place_above_the_live_tail() {
    let (mut fx, link) = away_on_a_link();
    wheel(&mut fx, 160.0, 2);
    for _ in 0..30 {
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    }
    assert!(!view(&fx).is_following_tail());
    assert_kept_through_a_break(&mut fx, &link);
}

#[test]
fn sync_offline_reader_rejects_a_live_tail_that_the_view_did_not_paint() {
    let (mut fx, link) = away_on_a_link();
    let sub = fx.app.sync.subscriber().expect("subscriber");
    let snap = snapshot(&fx);
    let horizon_core::sync::RemoteConversationStatus::Document(tail) = &snap.status else {
        panic!("live document");
    };
    // The same text in another document is no proof that this view showed the retained one.
    let mut other = ConversationView::new(0);
    let copy = std::sync::Arc::new(tail.as_ref().clone());
    other.note_painted_history(sub, Some(&snap), &copy);

    interrupt(&fx, &link);
    let sub = fx.app.sync.subscriber().expect("subscriber");
    assert!(other.disconnected_history(sub, "home-paging", "p-mirror-1").is_none());
    assert!(
        view(&fx)
            .disconnected_history(sub, "home-paging", "another-panel")
            .is_none()
    );
    assert!(is_conversation(&fx));
    sub.set_conversation_subscriptions(Vec::new());
    assert!(!is_conversation(&fx));
    assert_eq!(visible_history(&mut fx), Vec::<String>::new());
}
