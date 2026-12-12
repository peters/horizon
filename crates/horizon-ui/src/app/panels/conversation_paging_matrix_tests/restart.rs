//! A home restart starts a new stream epoch while the away view reads older history.

use std::time::{Duration, Instant};

use egui::{Event, Modifiers, MouseWheelUnit, TouchPhase, Vec2};

use horizon_core::sync::{RemoteConversationSnapshot, RemoteConversationStatus};

use super::{
    AwayMirrorFixture, ScrollInputKind, TURNS, VIEWPORT, build_synthetic_claude_history, drive_input_to_top, raw_input,
    setup_away_mirrored_app, start_home_service_with_claude_panel, step_panels_only,
};

/// Turns that the restarted panel shows before the away device connects again.
const FIRST_TURNS: usize = 5;
const TURNS_PER_FRAME: usize = 20;

fn snapshot(fx: &AwayMirrorFixture) -> RemoteConversationSnapshot {
    fx.app
        .sync
        .subscriber()
        .expect("sub")
        .remote_conversation("home-paging", "p-mirror-1")
        .expect("snap")
}

fn tail_first_line(snap: &RemoteConversationSnapshot) -> Option<u64> {
    match &snap.status {
        RemoteConversationStatus::Document(doc) => doc.blocks.first().map(|block| block.id.line()),
        RemoteConversationStatus::Fallback(_) | RemoteConversationStatus::Loading => None,
    }
}

fn older_history_is_loaded(snap: &RemoteConversationSnapshot) -> bool {
    let oldest_loaded = snap
        .history_document
        .as_ref()
        .and_then(|doc| doc.blocks.first().map(|block| block.id.line()));
    !snap.loading_older
        && oldest_loaded
            .zip(tail_first_line(snap))
            .is_some_and(|(oldest, tail)| oldest < tail)
}

/// Step frames without input until `done` holds. Returns `false` at the time limit.
fn step_until(fx: &mut AwayMirrorFixture, limit: Duration, done: impl Fn(&RemoteConversationSnapshot) -> bool) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
        if done(&snapshot(fx)) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn wheel(fx: &mut AwayMirrorFixture, delta_y: f32, frames: usize) {
    let center = fx
        .app
        .panel_render_caches
        .conversation_views
        .get(&fx.mirror_id)
        .expect("view")
        .last_scroll_rect()
        .center();
    for _ in 0..frames {
        let wheel = Event::MouseWheel {
            source: egui::MouseWheelSource::Trackpad,
            unit: MouseWheelUnit::Point,
            delta: Vec2::new(0.0, delta_y),
            phase: TouchPhase::Move,
            modifiers: Modifiers::NONE,
        };
        let _ = step_panels_only(
            &fx.ctx,
            &mut fx.app,
            &mut fx.clock,
            vec![Event::PointerMoved(center), wheel],
        );
    }
}

/// Start the home again on the same address. As a real home does, the agent of the panel
/// starts again: its transcript starts with `FIRST_TURNS` turns and gets the other turns later.
fn restart_home_on_the_same_address(fx: &mut AwayMirrorFixture) {
    let url = fx.home.loopback_ws_url();
    let port: u16 = url
        .trim_end_matches("/sync")
        .rsplit(':')
        .next()
        .and_then(|port| port.parse().ok())
        .expect("home port");
    fx.home.stop(Duration::from_millis(500));
    // The away device sees the lost connection, as it does when a real home is down for some
    // seconds. A real panel then shows its terminal mirror in the same view, and that
    // document moves the view to its top. This panel has no terminal mirror, so the test
    // moves the view in the same way.
    let deadline = Instant::now() + Duration::from_secs(10);
    while fx.app.sync.subscriber().expect("sub").hub_supports_conversation() {
        assert!(
            Instant::now() < deadline,
            "the away device must see the lost connection"
        );
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
        std::thread::sleep(Duration::from_millis(15));
    }
    let view = fx.app.panel_render_caches.conversation_views.get_mut(&fx.mirror_id);
    let _ = view.expect("view").scroll_to_loaded_top();
    for _ in 0..5 {
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    }
    let (home, src_term) = start_home_service_with_claude_panel(&fx.temp, port, FIRST_TURNS);
    fx.home = home;
    fx.src_term = src_term;
}

/// Print the turns after `FIRST_TURNS` in the restarted panel, some turns for each frame.
fn print_the_other_turns(fx: &mut AwayMirrorFixture) {
    let mut turn = FIRST_TURNS + 1;
    while turn <= TURNS {
        let count = TURNS_PER_FRAME.min(TURNS + 1 - turn);
        fx.src_term
            .write_input(&build_synthetic_claude_history("harbour", turn, count));
        turn += count;
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// Logical line of the block at the top of the view, `None` at the live bottom.
fn reading_line(fx: &AwayMirrorFixture) -> Option<u64> {
    let view = fx.app.panel_render_caches.conversation_views.get(&fx.mirror_id);
    let reading = view.expect("view").paging_state().remote_reading?;
    Some(reading.key.1.line())
}

#[test]
fn sync_away_view_loads_older_history_again_after_a_home_restart() {
    let mut fx = setup_away_mirrored_app();
    for page in 1..=3_u64 {
        let generation = snapshot(&fx).history_generation;
        drive_input_to_top(
            &fx.ctx,
            &mut fx.app,
            fx.mirror_id,
            &mut fx.clock,
            ScrollInputKind::MouseWheel,
            |_, _| {},
        );
        assert!(
            step_until(&mut fx, Duration::from_secs(10), |snap| {
                older_history_is_loaded(snap) && snap.history_generation > generation
            }),
            "older page {page} must load before the restart"
        );
    }
    wheel(&mut fx, -600.0, 2);
    let _ = step_until(&mut fx, Duration::from_secs(1), |_| false);
    let epoch_before = snapshot(&fx).stream_epoch;
    let line_before = reading_line(&fx).expect("the view reads older history before the restart");
    assert!(
        tail_first_line(&snapshot(&fx)).is_some_and(|tail| line_before < tail),
        "the reading line must be in the older history before the restart"
    );

    restart_home_on_the_same_address(&mut fx);
    assert!(
        step_until(&mut fx, Duration::from_secs(20), |snap| {
            snap.stream_epoch != 0 && snap.stream_epoch != epoch_before
        }),
        "the restarted home must publish a new stream epoch"
    );
    print_the_other_turns(&mut fx);

    assert!(
        step_until(&mut fx, Duration::from_secs(30), older_history_is_loaded),
        "the older history must load again after the home restart without input"
    );
    let _ = step_until(&mut fx, Duration::from_secs(10), |snap| {
        snap.history_document
            .as_ref()
            .and_then(|doc| doc.blocks.first())
            .is_some_and(|block| block.id.line() <= line_before)
    });
    let _ = step_until(&mut fx, Duration::from_secs(1), |_| false);
    assert_eq!(
        reading_line(&fx),
        Some(line_before),
        "the view must show the same line again after the home restart"
    );
}

/// Frames that do not show the mirrored document, for example while the connection is lost
/// and the panel shows its terminal mirror, move the view. The person did not scroll, so the
/// view must show the same message when the mirrored document is back.
#[test]
fn sync_away_view_shows_the_same_message_after_frames_without_the_mirrored_document() {
    let mut fx = setup_away_mirrored_app();
    let generation = snapshot(&fx).history_generation;
    drive_input_to_top(
        &fx.ctx,
        &mut fx.app,
        fx.mirror_id,
        &mut fx.clock,
        ScrollInputKind::MouseWheel,
        |_, _| {},
    );
    assert!(
        step_until(&mut fx, Duration::from_secs(10), |snap| {
            older_history_is_loaded(snap) && snap.history_generation > generation
        }),
        "an older page must load"
    );
    wheel(&mut fx, -600.0, 2);
    let _ = step_until(&mut fx, Duration::from_secs(1), |_| false);
    let line_before = reading_line(&fx).expect("the view reads older history");

    for _ in 0..3 {
        fx.clock += 1.0 / 60.0;
        let mut input = raw_input(VIEWPORT, None);
        input.time = Some(fx.clock);
        let _ = fx.ctx.run_ui(input, |_| {});
    }
    let view = fx.app.panel_render_caches.conversation_views.get_mut(&fx.mirror_id);
    let _ = view.expect("view").scroll_to_loaded_top();
    let _ = step_until(&mut fx, Duration::from_secs(1), |_| false);

    assert_eq!(
        reading_line(&fx),
        Some(line_before),
        "the view must show the same line again after the interruption"
    );
}
