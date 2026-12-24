//! The text keeps its place while a person holds the scroll bar thumb still.

use std::fmt::Write as _;
use std::time::Duration;

use egui::PointerButton;

use super::{
    CanvasViewState, Event, Modifiers, Pos2, build_synthetic_claude_history, settle_paged_app, setup_paged_app,
    step_panels_only, text_shapes,
};

/// The movements of a question between two frames of a still thumb, for each stop of a slow drag,
/// and the number of stops where a page arrived.
fn moves_with_a_still_thumb(older: Option<&str>) -> (Vec<String>, usize) {
    let (_temp, ctx, mut app, panel_id) = setup_paged_app(if older.is_some() { 1 } else { 840 }, 120);
    if let Some(older) = older {
        let mut history = older.to_owned();
        history.push_str(&String::from_utf8(build_synthetic_claude_history("harbour", 500, 300)).expect("text"));
        app.board
            .panel_mut(panel_id)
            .and_then(|panel| panel.terminal_mut())
            .expect("terminal")
            .feed_static_bytes(history.as_bytes());
    }
    app.sidebar_visible = false;
    let mut clock = 1.0_f64;
    settle_paged_app(&ctx, &mut app, panel_id, &mut clock);
    app.canvas_view = CanvasViewState::default();
    for _ in 0..3 {
        let _ = step_panels_only(&ctx, &mut app, &mut clock, Vec::new());
    }
    let (clip, bar) = {
        let view = &app.panel_render_caches.conversation_views[&panel_id];
        let id = view.last_scroll_area_id_for_test().expect("scroll area");
        (
            view.last_scroll_rect(),
            ctx.read_response(id.with(1usize)).expect("scroll bar").rect,
        )
    };
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let bottom = Pos2::new(bar.center().x, bar.bottom() - 6.0);
    for _ in 0..4 {
        let _ = step_panels_only(&ctx, &mut app, &mut clock, vec![Event::PointerMoved(bottom)]);
    }
    let _ = step_panels_only(&ctx, &mut app, &mut clock, vec![button(bottom, true)]);
    let mut pos = bottom;
    let (mut moves, mut arrivals) = (Vec::new(), 0);
    // At each stop the pointer is still until no page loads and the text rests.
    while pos.y > bar.top() + 0.3 * bar.height() {
        pos.y -= 5.0;
        let pages_before = app
            .board
            .panel(panel_id)
            .expect("panel")
            .conversation()
            .older_page_count();
        let _ = step_panels_only(&ctx, &mut app, &mut clock, vec![Event::PointerMoved(pos)]);
        let mut frames = Vec::new();
        let mut quiet = 0;
        while quiet < 12 {
            let output = step_panels_only(&ctx, &mut app, &mut clock, Vec::new());
            let conversation = app.board.panel(panel_id).expect("panel").conversation();
            quiet = if conversation.is_page_job_in_flight() {
                0
            } else {
                quiet + 1
            };
            let questions: Vec<(String, f32)> = text_shapes(&output)
                .into_iter()
                .filter(|shape| shape.pos.y > clip.top() && shape.pos.y < clip.bottom())
                .filter(|shape| {
                    let text = shape.galley.text();
                    text.starts_with("harbour turn ") || text.starts_with("dense question ")
                })
                .map(|shape| (shape.galley.text().to_owned(), shape.pos.y))
                .collect();
            frames.push(questions);
            // The page can arrive in this pause, so no pause comes before the first still frame.
            std::thread::sleep(Duration::from_millis(3));
        }
        let pages_after = app
            .board
            .panel(panel_id)
            .expect("panel")
            .conversation()
            .older_page_count();
        let page_arrived = pages_after != pages_before;
        arrivals += usize::from(page_arrived);
        for pair in frames.windows(2) {
            let Some((text, y)) = pair[0].first() else {
                continue;
            };
            let points = pair[1]
                .iter()
                .find(|(other, _)| other == text)
                .map(|(_, next)| next - y);
            if points.is_none_or(|points| points.abs() > 1.0) {
                let points = points.map_or("off the screen".to_owned(), |points| format!("{points:.1} points"));
                moves.push(format!("{points}, page arrived: {page_arrived}"));
            }
        }
    }
    (moves, arrivals)
}

fn assert_still(older: Option<&str>) {
    let (moves, arrivals) = moves_with_a_still_thumb(older);
    assert!(arrivals > 3, "{arrivals} pages");
    assert!(moves.is_empty(), "{arrivals} stops with a new page, moves: {moves:#?}");
}

#[test]
fn an_older_page_like_the_loaded_one_does_not_move_the_text_while_the_thumb_is_held_still() {
    assert_still(None);
}

#[test]
fn a_dense_older_page_does_not_move_the_text_while_the_thumb_is_held_still() {
    // One paragraph for each ten rows: fewer points for each row than in the loaded part.
    let row = "  basin sensors stay nominal and the harbour gauge agrees with the table of the coast for this tide\r\n";
    let older = (0..360).fold(String::new(), |mut out, n| {
        let _ = write!(
            out,
            "\u{276f} dense question {n:04}\r\n\r\n\u{23fa} Dense answer {n:04}.\r\n{}\r\n",
            row.repeat(10)
        );
        out
    });
    assert_still(Some(&older));
}
