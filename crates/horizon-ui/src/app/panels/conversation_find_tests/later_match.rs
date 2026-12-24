//! Find that starts with no matches, and output that adds the first match later.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use egui::{Event, FullOutput, Key, Modifiers, Vec2};
use horizon_core::Panel;

use super::super::conversation_find::compute_counter_text_for_test;
use super::{key_press, linux_ctrl, settle_find_worker, setup_find_app, step_frame};
use crate::conversation_view::find_bar::FindCounterText;

/// Text and top of each reply that is completely in view in one painted frame.
fn replies_in_view(output: &FullOutput) -> Vec<(String, f32)> {
    let in_view = |clipped: &egui::epaint::ClippedShape| match &clipped.shape {
        egui::Shape::Text(text) if text.galley.text().starts_with("Reading ") => {
            let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
            let visible = clipped.clip_rect.contains_rect(rect);
            visible.then(|| (text.galley.text().to_owned(), rect.top()))
        }
        _ => None,
    };
    output.shapes.iter().filter_map(in_view).collect()
}

#[test]
fn new_output_with_the_first_match_keeps_the_reading_position() {
    for (added, counter) in [
        ("A calm reading.", FindCounterText::NoMatches),
        ("The needle moved.", FindCounterText::Position { current: 1, total: 1 }),
    ] {
        let mut replay = String::new();
        for i in 1..=40 {
            let _ = write!(
                replay,
                "\u{276f} Turn {i:02}: read the gauge.\r\n\r\n\u{23fa} Reading {i:02} is steady.\r\n\r\n"
            );
        }
        let (_temp, ctx, mut app, panel_id, _writes, mut clock) = setup_find_app(replay.as_bytes(), [936.0, 520.0]);
        let _ = step_frame(&ctx, &mut app, &mut clock, vec![key_press(Key::F, linux_ctrl())]);
        let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
        let _ = step_frame(&ctx, &mut app, &mut clock, vec![Event::Text("needle".to_owned())]);
        settle_find_worker(&ctx, &mut app, &mut clock);
        assert_eq!(
            compute_counter_text_for_test(&app.panel_render_caches.conversation_finds[&panel_id]),
            FindCounterText::NoMatches
        );

        // The reader scrolls to an earlier reply with the wheel.
        let hover = app.panel_screen_rects[&panel_id].center();
        for _ in 0..20 {
            let wheel = Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0.0, 60.0),
                phase: egui::TouchPhase::Move,
                modifiers: Modifiers::NONE,
                source: egui::MouseWheelSource::Unknown,
            };
            let _ = step_frame(&ctx, &mut app, &mut clock, vec![Event::PointerMoved(hover), wheel]);
        }
        for _ in 0..40 {
            let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
        }
        let before = replies_in_view(&step_frame(&ctx, &mut app, &mut clock, Vec::new()));
        assert!(!before.is_empty(), "the reader sees an earlier reply");
        assert!(!app.panel_render_caches.conversation_views[&panel_id].is_following_tail());

        // The agent writes one more reply.
        let submits = app.panel_render_caches.conversation_finds[&panel_id].worker_submits();
        app.board
            .panel(panel_id)
            .and_then(Panel::terminal)
            .expect("terminal")
            .feed_static_bytes(format!("\u{23fa} {added}\r\n\r\n").as_bytes());
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.panel_render_caches.conversation_finds[&panel_id].worker_submits() == submits {
            assert!(Instant::now() < deadline, "the new reply must reach Find");
            let _ = step_frame(&ctx, &mut app, &mut clock, Vec::new());
            std::thread::sleep(Duration::from_millis(5));
        }
        settle_find_worker(&ctx, &mut app, &mut clock);
        let mut after = Vec::new();
        for _ in 0..10 {
            after = replies_in_view(&step_frame(&ctx, &mut app, &mut clock, Vec::new()));
        }
        assert_eq!(
            compute_counter_text_for_test(&app.panel_render_caches.conversation_finds[&panel_id]),
            counter,
            "{added:?}"
        );
        assert_eq!(after, before, "{added:?} moved the text that the reader sees");
    }
}
