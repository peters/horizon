//! The wait for older history after Home: a page that fails, a home that goes offline, a
//! slow link, and Find.

use std::time::{Duration, Instant};

use egui::{Context, Event, FullOutput, Key};
use horizon_core::PanelId;
use horizon_netsim::{LinkProxy, ProfileName, ProxyConfig};

use super::super::{TURNS, find_text_screen_y, setup_away_via};
use super::{
    AwayMirrorFixture, HorizonApp, build_synthetic_claude_history, collect_output_texts, home_until_first_turn,
    older_pages, paged_app, press, step_panels_only,
};
use crate::conversation_view::ConversationView;

const LOADING: &str = "Loading earlier messages…";
const AVAILABLE: &str = "Scroll up for earlier messages";
const LIMIT: Duration = Duration::from_secs(20);

fn view(app: &HorizonApp, id: PanelId) -> &ConversationView {
    &app.panel_render_caches.conversation_views[&id]
}

fn shows(output: &FullOutput, label: &str) -> bool {
    collect_output_texts(output).iter().any(|text| text.starts_with(label))
}

/// Step frames until `done` is true for a frame, and return that frame.
fn step_until(
    (ctx, app, clock): (&Context, &mut HorizonApp, &mut f64),
    mut events: Vec<Event>,
    what: &str,
    mut done: impl FnMut(&HorizonApp, &FullOutput) -> bool,
) -> FullOutput {
    let deadline = Instant::now() + LIMIT;
    loop {
        let output = step_panels_only(ctx, app, clock, std::mem::take(&mut events));
        if done(app, &output) {
            return output;
        }
        assert!(Instant::now() < deadline, "{what}: {:?}", collect_output_texts(&output));
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// The view rests with the oldest loaded message at the top, and the row does not claim a load.
fn assert_rests_at_the_oldest_loaded_message(app: &HorizonApp, id: PanelId, output: &FullOutput) {
    let view = view(app, id);
    assert!(!view.is_scroll_animating(), "the wait must end");
    let hidden = view.scroll_offset_y() - view.top_reserve_height();
    assert!((-1.0..=60.0).contains(&hidden), "{hidden} points below the top");
    let texts = collect_output_texts(output);
    assert!(shows(output, "harbour turn "), "an empty area: {texts:?}");
    assert!(shows(output, AVAILABLE) && !shows(output, LOADING), "{texts:?}");
}

/// Home does not go to the empty area again while no page can arrive.
fn assert_home_shows_no_loading_row(ctx: &Context, app: &mut HorizonApp, clock: &mut f64) {
    let mut events = vec![press(Key::Home)];
    for _ in 0..20 {
        let output = step_panels_only(ctx, app, clock, std::mem::take(&mut events));
        assert!(!shows(&output, LOADING), "{:?}", collect_output_texts(&output));
        assert!(shows(&output, "harbour turn "));
    }
}

#[test]
fn a_local_page_that_fails_ends_the_wait_at_the_oldest_loaded_message() {
    for loaded_pages in [0, 1] {
        let (_temp, ctx, mut app, id, mut clock) = paged_app(840);
        let mut events = vec![press(Key::Home)];
        if loaded_pages > 0 {
            let _ = step_until(
                (&ctx, &mut app, &mut clock),
                std::mem::take(&mut events),
                "one page",
                |app, _| older_pages(app, id) >= loaded_pages,
            );
        }
        // The worker forgets the panel, so each later page job gives no page.
        app.conversation_worker.cancel_panel(id);
        let _ = step_until(
            (&ctx, &mut app, &mut clock),
            events,
            "a failed page must end the wait",
            |app, _| !view(app, id).is_scroll_animating() && !view(app, id).is_following_tail(),
        );
        for _ in 0..5 {
            let output = step_panels_only(&ctx, &mut app, &mut clock, Vec::new());
            assert_rests_at_the_oldest_loaded_message(&app, id, &output);
        }
        assert_home_shows_no_loading_row(&ctx, &mut app, &mut clock);
    }
}

#[test]
fn a_page_that_no_worker_takes_ends_the_wait() {
    let (_temp, ctx, mut app, id, mut clock) = paged_app(840);
    app.conversation_worker.shutdown();
    let output = step_until(
        (&ctx, &mut app, &mut clock),
        vec![press(Key::Home)],
        "a refused page must end the wait",
        |app, _| !view(app, id).is_scroll_animating() && !view(app, id).is_following_tail(),
    );
    assert_rests_at_the_oldest_loaded_message(&app, id, &output);
}

/// A mirrored panel over a link of 100 ms for each round trip, so the wait is visible.
fn slow_mirror() -> (AwayMirrorFixture, LinkProxy) {
    let mut link = None;
    let fx = setup_away_via(build_synthetic_claude_history("harbour", 1, TURNS), |home| {
        let url = home.loopback_ws_url();
        let target = url
            .strip_prefix("ws://")
            .and_then(|addr| addr.strip_suffix("/sync"))
            .and_then(|addr| addr.parse().ok())
            .expect("home loopback address");
        let proxy =
            LinkProxy::start(ProxyConfig::for_target(target, ProfileName::MidHaul.profile())).expect("test link");
        let endpoint = format!("ws://{}/sync", proxy.local_addr());
        link = Some(proxy);
        endpoint
    });
    (fx, link.expect("subscriber link"))
}

/// Press Home and step until the view shows only the loading row.
fn wait_on_mirror(fx: &mut AwayMirrorFixture) {
    let id = fx.mirror_id;
    let _ = step_until(
        (&fx.ctx, &mut fx.app, &mut fx.clock),
        vec![press(Key::Home)],
        "the view must wait for older history",
        |app, output| view(app, id).scroll_offset_y() <= 0.5 && shows(output, LOADING),
    );
    assert!(view(&fx.app, id).is_scroll_animating());
}

#[test]
fn sync_a_home_that_goes_offline_ends_the_wait_and_a_return_allows_it_again() {
    let (mut fx, _link) = slow_mirror();
    let id = fx.mirror_id;
    wait_on_mirror(&mut fx);
    // The hub still answers. Only the home of the panel is gone.
    let live = fx
        .app
        .sync
        .subscriber()
        .expect("subscriber")
        .board_summary()
        .expect("summary");
    let mut offline = live.clone();
    for node in &mut offline.nodes {
        node.online = false;
    }
    fx.app.sync.set_cached_summary_for_test(offline);
    let output = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    assert_rests_at_the_oldest_loaded_message(&fx.app, id, &output);
    assert_home_shows_no_loading_row(&fx.ctx, &mut fx.app, &mut fx.clock);

    // The next page comes above the message, and the message does not move.
    let output = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    let oldest = collect_output_texts(&output)
        .into_iter()
        .find(|text| text.starts_with("harbour turn "))
        .expect("oldest loaded message");
    let place = find_text_screen_y(&output, &oldest).expect("place of the message");
    let reserve = view(&fx.app, id).top_reserve_height();
    fx.app.sync.set_cached_summary_for_test(live);
    let _ = step_until(
        (&fx.ctx, &mut fx.app, &mut fx.clock),
        Vec::new(),
        "an older page must arrive",
        |app, output| {
            let now = find_text_screen_y(output, &oldest).expect("the message must stay in view");
            assert!(
                (now - place).abs() <= 0.5,
                "a page moved {oldest} from {place} to {now}"
            );
            view(app, id).top_reserve_height() < reserve
        },
    );
    let _ = home_until_first_turn(&fx.ctx, &mut fx.app, &mut fx.clock, LIMIT);
}

#[test]
fn sync_a_slow_page_keeps_the_wait() {
    let (mut fx, _link) = slow_mirror();
    let id = fx.mirror_id;
    wait_on_mirror(&mut fx);
    let _ = step_until(
        (&fx.ctx, &mut fx.app, &mut fx.clock),
        Vec::new(),
        "the first message must show",
        |app, output| {
            let arrived = shows(output, super::FIRST_TURN);
            assert!(
                arrived || view(app, id).is_scroll_animating(),
                "a slow page ended the wait"
            );
            arrived
        },
    );
}

#[test]
fn sync_find_in_the_wait_goes_to_a_loaded_match_and_does_not_stop_for_a_later_one() {
    for (query, ends_the_wait) in [("harbour turn 0590", true), ("harbour turn 0001", false)] {
        let (mut fx, _link) = slow_mirror();
        let id = fx.mirror_id;
        wait_on_mirror(&mut fx);
        // The Find field shows the query without the colon.
        let message = format!("{query}:");
        let find = fx.app.panel_render_caches.conversation_finds.entry(id).or_default();
        find.open_and_focus();
        find.set_query_for_test(query);
        let _ = step_until(
            (&fx.ctx, &mut fx.app, &mut fx.clock),
            Vec::new(),
            "the message must show",
            |_, output| shows(output, &message),
        );
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(10));
            let output = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
            assert!(shows(&output, &message), "the view must stay at {query}");
        }
        assert!(!view(&fx.app, id).is_scroll_animating());
        let at_first_message = view(&fx.app, id).scroll_offset_y() <= view(&fx.app, id).top_reserve_height() + 60.0;
        assert_eq!(at_first_message, !ends_the_wait, "{query}");
    }
}
