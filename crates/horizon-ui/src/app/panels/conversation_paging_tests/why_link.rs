//! The link of the Why sheet to a message in a loaded older page of a local panel (CONV-314).

use egui::PointerButton;
use horizon_conversation::{BlockBody, ConversationDocument};

use super::super::conversation_composer_tests::find_text_rect;
use super::*;

const REQUEST: &str = "Keep the station report";

fn has_message(document: &ConversationDocument) -> bool {
    let mut blocks = document.blocks.iter();
    blocks.any(|block| matches!(block.body, BlockBody::Person(_)))
}

/// Click the text or the place, and return the next frame.
fn click(ctx: &egui::Context, app: &mut HorizonApp, clock: &mut f64, pos: egui::Pos2) -> FullOutput {
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let _ = step_app_frame(ctx, app, clock, vec![Event::PointerMoved(pos), button(true)]);
    let _ = step_app_frame(ctx, app, clock, vec![button(false)]);
    step_app_frame(ctx, app, clock, Vec::new())
}

#[test]
fn local_why_sheet_goes_to_a_message_in_a_loaded_older_page() {
    let (_temp, ctx, mut app, panel_id) = setup_paged_app(0, 100);
    let mut clock = 1.0_f64;
    let feed = |app: &mut HorizonApp, rows: &str| {
        let terminal = app.board.panel_mut(panel_id).and_then(|panel| panel.terminal_mut());
        terminal.expect("terminal").feed_static_bytes(rows.as_bytes());
    };
    feed(&mut app, &format!("\u{276f} {REQUEST}\r\n\r\n"));
    for part in 0..14 {
        let mut rows = String::new();
        for reading in 0..100 {
            let _ = write!(rows, "\u{23fa} Reading {part}-{reading} is nominal.\r\n\r\n");
        }
        feed(&mut app, &rows);
        settle_paged_app(&ctx, &mut app, panel_id, &mut clock);
    }
    let source = app.board.panel(panel_id).expect("panel").conversation();
    assert!(
        !has_message(&source.current().expect("tail")),
        "precondition: the message is above the tail"
    );

    let link = |ctx: &egui::Context, app: &mut HorizonApp, clock: &mut f64| {
        let strip = app.panel_render_caches.conversation_views[&panel_id].why_strip();
        let place = strip.last_strip_screen_rect().expect("strip").center();
        let output = click(ctx, app, clock, place);
        assert!(
            app.panel_render_caches.conversation_views[&panel_id]
                .why_strip()
                .is_open()
        );
        find_text_rect(&output, "Go to the message")
    };
    assert_eq!(
        link(&ctx, &mut app, &mut clock),
        None,
        "the message is in no loaded page"
    );
    app.panel_render_caches
        .conversation_views
        .get_mut(&panel_id)
        .expect("view")
        .why_strip_mut()
        .close();

    scroll_to_top_and_wait_for_all_pages(&ctx, &mut app, panel_id, &mut clock, 1);
    settle_paged_app(&ctx, &mut app, panel_id, &mut clock);
    // The first text of the page is the message, so the jump starts at another place.
    let views = &mut app.panel_render_caches.conversation_views;
    views.get_mut(&panel_id).expect("view").set_scroll_offset_y(600.0);
    let _ = step_app_frame(&ctx, &mut app, &mut clock, Vec::new());
    let link = link(&ctx, &mut app, &mut clock)
        .expect("the link to the message")
        .center();
    let _ = click(&ctx, &mut app, &mut clock, link);
    let view = &app.panel_render_caches.conversation_views[&panel_id];
    assert!(!view.why_strip().is_open(), "the link goes to the message");
    assert!(view.scroll_offset_y() < 600.0, "the view did not move to the message");
}
