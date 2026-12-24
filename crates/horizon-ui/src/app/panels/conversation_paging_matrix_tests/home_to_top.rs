//! One Home press goes to the first message of the whole history.

mod wait_end;

use std::time::{Duration, Instant};

use horizon_core::Terminal;

use super::{
    AwayMirrorFixture, CanvasViewState, Event, HorizonApp, Key, Modifiers, PanelId, build_synthetic_claude_history,
    collect_output_texts, settle_paged_app, setup_away_mirrored_app, setup_paged_app, step_panels_only,
};

const FIRST_TURN: &str = "harbour turn 0001";

fn press(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::CTRL,
    }
}

/// Press Home one time and step frames until the first turn is on the screen. Returns
/// the time and the longest frame.
fn home_until_first_turn(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    clock: &mut f64,
    limit: Duration,
) -> (Duration, Duration) {
    let start = Instant::now();
    let mut longest = Duration::ZERO;
    let mut events = vec![press(Key::Home)];
    loop {
        let frame = Instant::now();
        let output = step_panels_only(ctx, app, clock, std::mem::take(&mut events));
        longest = longest.max(frame.elapsed());
        let texts = collect_output_texts(&output);
        if texts.iter().any(|text| text.starts_with(FIRST_TURN)) {
            return (start.elapsed(), longest);
        }
        assert!(
            start.elapsed() < limit,
            "one Home press must reach the first turn: {texts:?}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn paged_app(turns: usize) -> (tempfile::TempDir, egui::Context, HorizonApp, PanelId, f64) {
    let (temp, ctx, mut app, panel_id) = setup_paged_app(turns, 120);
    app.sidebar_visible = false;
    let mut clock = 1.0_f64;
    settle_paged_app(&ctx, &mut app, panel_id, &mut clock);
    app.canvas_view = CanvasViewState::default();
    let _ = step_panels_only(&ctx, &mut app, &mut clock, Vec::new());
    (temp, ctx, app, panel_id, clock)
}

fn older_pages(app: &HorizonApp, panel_id: PanelId) -> usize {
    app.board
        .panel(panel_id)
        .expect("panel")
        .conversation()
        .older_page_count()
}

#[test]
fn one_home_press_shows_the_first_message_of_the_whole_history() {
    let (_temp, ctx, mut app, panel_id, mut clock) = paged_app(840);
    let _ = home_until_first_turn(&ctx, &mut app, &mut clock, Duration::from_secs(20));
    assert!(
        older_pages(&app, panel_id) > 1,
        "the fixture needs more than one older page"
    );
    for _ in 0..20 {
        let output = step_panels_only(&ctx, &mut app, &mut clock, Vec::new());
        let texts = collect_output_texts(&output);
        assert!(texts.iter().any(|text| text.starts_with(FIRST_TURN)), "{texts:?}");
    }
    assert!(!app.panel_render_caches.conversation_views[&panel_id].is_scroll_animating());
}

#[test]
fn one_home_press_reaches_the_first_message_on_a_mirrored_panel() {
    let mut fx: AwayMirrorFixture = setup_away_mirrored_app();
    let _ = home_until_first_turn(&fx.ctx, &mut fx.app, &mut fx.clock, Duration::from_secs(20));
}

#[test]
fn end_during_the_way_to_the_top_returns_to_the_live_end() {
    let (_temp, ctx, mut app, panel_id, mut clock) = paged_app(840);
    let _ = step_panels_only(&ctx, &mut app, &mut clock, vec![press(Key::Home)]);
    let deadline = Instant::now() + Duration::from_secs(10);
    while older_pages(&app, panel_id) == 0 {
        assert!(Instant::now() < deadline, "the first older page must load");
        std::thread::sleep(Duration::from_millis(2));
        let _ = step_panels_only(&ctx, &mut app, &mut clock, Vec::new());
    }
    let _ = step_panels_only(&ctx, &mut app, &mut clock, vec![press(Key::End)]);
    for _ in 0..60 {
        std::thread::sleep(Duration::from_millis(2));
        let _ = step_panels_only(&ctx, &mut app, &mut clock, Vec::new());
    }
    assert!(app.panel_render_caches.conversation_views[&panel_id].is_following_tail());
}

/// Print the cost of one Home press. Run it in a release build with
/// `--run-ignored only --no-capture`.
#[test]
#[ignore = "measurement"]
fn measure_home_in_long_histories() {
    for rows in [10_000, 100_000] {
        let (_temp, ctx, mut app, panel_id) = setup_paged_app(10, 120);
        app.sidebar_visible = false;
        let payload = build_synthetic_claude_history("harbour", 1, rows / 7);
        *app.board
            .panel_mut(panel_id)
            .and_then(|panel| panel.terminal_mut())
            .expect("terminal") = Terminal::new_static(36, 120, rows + 10_000, false, &payload, false);
        let mut clock = 1.0_f64;
        settle_paged_app(&ctx, &mut app, panel_id, &mut clock);
        app.canvas_view = CanvasViewState::default();
        let _ = step_panels_only(&ctx, &mut app, &mut clock, Vec::new());
        let source = app.board.panel(panel_id).expect("panel").conversation();
        let total = source.loaded_history_rows() + source.unloaded_older_rows();
        let (time, longest) = home_until_first_turn(&ctx, &mut app, &mut clock, Duration::from_secs(300));
        eprintln!(
            "{total} rows: first message after {time:?}, longest frame {longest:?}, {} older pages in memory",
            older_pages(&app, panel_id)
        );
    }
}
