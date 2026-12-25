//! The wait for older history after Home: a page that fails, a home that goes offline, a
//! slow link, input of the person, and Find.

use std::time::{Duration, Instant};

use egui::{Context, Event, FullOutput, Key, Modifiers, MouseWheelUnit, PointerButton, TouchPhase, Vec2, pos2};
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
        // A cancel drops a queued page job without an answer, so none may be queued.
        assert!(app.conversation_worker.wait_until_idle(LIMIT));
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
fn wait_at_the_top(ctx: &Context, app: &mut HorizonApp, clock: &mut f64, id: PanelId) {
    let _ = step_until(
        (ctx, app, clock),
        vec![press(Key::Home)],
        "the view must wait for older history",
        |app, output| view(app, id).scroll_offset_y() <= 0.5 && shows(output, LOADING),
    );
    assert!(view(app, id).is_scroll_animating());
}

fn wait_on_mirror(fx: &mut AwayMirrorFixture) {
    wait_at_the_top(&fx.ctx, &mut fx.app, &mut fx.clock, fx.mirror_id);
}

#[derive(Clone, Copy, Debug)]
enum Input {
    PageDown,
    Wheel,
    Drag,
}

impl Input {
    const ALL: [Self; 3] = [Self::PageDown, Self::Wheel, Self::Drag];

    /// The events of each frame. The pointer is already at its first place.
    fn frames(self, ctx: &Context, view: &ConversationView) -> Vec<Vec<Event>> {
        let id = view.last_scroll_area_id_for_test().expect("scroll area");
        let bar = ctx.read_response(id.with(1usize)).expect("scroll bar");
        // The canvas moves the layer of the panel on the screen.
        let to_screen = ctx.layer_transform_to_global(bar.layer_id).unwrap_or_default();
        let thumb = to_screen * pos2(bar.rect.center().x, bar.rect.top() + 6.0);
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        match self {
            Self::PageDown => vec![vec![Event::Key {
                key: Key::PageDown,
                physical_key: Some(Key::PageDown),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]],
            Self::Wheel => vec![vec![
                Event::PointerMoved(thumb - Vec2::new(200.0, -100.0)),
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: Vec2::new(0.0, -90.0),
                    phase: TouchPhase::Move,
                    modifiers: Modifiers::NONE,
                    source: egui::MouseWheelSource::Trackpad,
                },
            ]],
            Self::Drag => vec![
                vec![Event::PointerMoved(thumb)],
                vec![button(thumb, true)],
                vec![Event::PointerMoved(thumb + Vec2::new(0.0, 2.0))],
                vec![Event::PointerMoved(thumb + Vec2::new(0.0, 4.0))],
                vec![button(thumb + Vec2::new(0.0, 4.0), false)],
            ],
        }
    }
}

/// The first message on the screen and its place. The text of a message starts with its number.
fn topmost_message(output: &FullOutput) -> Option<(String, f32)> {
    let message = collect_output_texts(output)
        .into_iter()
        .filter(|text| text.starts_with("harbour turn "))
        .min()?;
    let place = find_text_screen_y(output, &message)?;
    Some((message, place))
}

/// The input moves the view from the oldest loaded message. No frame after it is empty,
/// the view does not go to the first message, and a later page does not move the text.
fn assert_input_moves_from_the_loaded_top(
    (ctx, app, clock): (&Context, &mut HorizonApp, &mut f64),
    id: PanelId,
    input: Input,
) {
    wait_at_the_top(ctx, app, clock, id);
    let reserve = view(app, id).top_reserve_height();
    // egui divides a wheel movement over some frames.
    let mut frames = input.frames(ctx, view(app, id));
    frames.extend(vec![Vec::new(); 30]);
    let mut first = None;
    for events in frames {
        let output = step_panels_only(ctx, app, clock, events);
        if view(app, id).is_scroll_animating() {
            assert!(first.is_none(), "{input:?}: the wait starts again");
            continue;
        }
        let top = topmost_message(&output).unwrap_or_else(|| panic!("{input:?}: an empty frame"));
        let _ = first.get_or_insert(top);
    }
    let (first, first_y) = first.unwrap_or_else(|| panic!("{input:?} must end the wait"));
    let output = step_panels_only(ctx, app, clock, Vec::new());
    let (message, place) = topmost_message(&output).expect("a message in the view");
    // `PageDown` is already one page down in the first frame.
    assert!(
        matches!(input, Input::PageDown) || message > first || (message == first && place < first_y - 30.0),
        "{input:?} must move down from {first} at {first_y}, not to {message} at {place}"
    );
    let mut frames_after_page = 0;
    let _ = step_until(
        (ctx, app, clock),
        Vec::new(),
        "an older page must arrive",
        |app, output| {
            let now = find_text_screen_y(output, &message);
            assert!(
                now.is_some_and(|now| (now - place).abs() <= 1.0),
                "{input:?}: {message} moved from {place} to {now:?}"
            );
            assert!(!shows(output, super::FIRST_TURN) && !view(app, id).is_scroll_animating());
            frames_after_page += usize::from(view(app, id).top_reserve_height() < reserve);
            frames_after_page > 10
        },
    );
}

/// The down key does not scroll this view, so the wait goes on. End goes to the live end,
/// and no frame on the way is empty.
fn assert_down_waits_and_end_goes_to_the_live_end(
    (ctx, app, clock): (&Context, &mut HorizonApp, &mut f64),
    id: PanelId,
) {
    let down = Event::Key {
        key: Key::ArrowDown,
        physical_key: Some(Key::ArrowDown),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    wait_at_the_top(ctx, app, clock, id);
    let output = step_panels_only(ctx, app, clock, vec![down]);
    assert!(shows(&output, LOADING) && view(app, id).is_scroll_animating());
    let mut events = vec![press(Key::End)];
    for frame in 0..60 {
        let output = step_panels_only(ctx, app, clock, std::mem::take(&mut events));
        assert!(topmost_message(&output).is_some(), "End: frame {frame} is empty");
    }
    assert!(view(app, id).is_following_tail());
}

#[test]
fn down_and_end_in_the_wait() {
    let (_temp, ctx, mut app, id, mut clock) = paged_app(840);
    assert_down_waits_and_end_goes_to_the_live_end((&ctx, &mut app, &mut clock), id);
}

#[test]
fn sync_down_and_end_in_the_wait_on_a_mirror() {
    let (mut fx, _link) = slow_mirror();
    let id = fx.mirror_id;
    assert_down_waits_and_end_goes_to_the_live_end((&fx.ctx, &mut fx.app, &mut fx.clock), id);
}

#[test]
fn input_in_the_wait_moves_from_the_oldest_loaded_message() {
    for input in Input::ALL {
        let (_temp, ctx, mut app, id, mut clock) = paged_app(840);
        assert_input_moves_from_the_loaded_top((&ctx, &mut app, &mut clock), id, input);
    }
}

#[test]
fn sync_input_in_the_wait_on_a_mirror_moves_from_the_oldest_loaded_message() {
    for input in Input::ALL {
        let (mut fx, _link) = slow_mirror();
        let id = fx.mirror_id;
        assert_input_moves_from_the_loaded_top((&fx.ctx, &mut fx.app, &mut fx.clock), id, input);
    }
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
