use egui::{Context, Event, FullOutput, Key, Modifiers, Rect, Shape};

use super::super::{
    CapturedWrites, HorizonApp, PanelId, REFUSES_WHILE_WORKING, VIEWPORT, WORKING_GROK_TRANSCRIPT, app_with_flag,
    key_press, key_release, raw_input, run_app_frame_with_input, take_writes,
};
use super::draft_with_pictures;

fn settle(ctx: &Context, app: &mut HorizonApp, events: Vec<Event>) -> FullOutput {
    let mut frame = |events| {
        let mut input = raw_input(VIEWPORT, None);
        input.events = events;
        input.predicted_dt = 1.0 / 30.0;
        input.time = Some(ctx.input(|i| i.time) + 1.0 / 30.0);
        run_app_frame_with_input(ctx, app, input)
    };
    let _ = frame(events);
    for _ in 0..10 {
        let _ = frame(Vec::new());
    }
    frame(Vec::new())
}

const DRAFT: &str = "one\ntwo\nthree\nfourx";

fn empty_field(ctx: &Context, app: &mut HorizonApp, height: f32, size: u16) -> (PanelId, CapturedWrites) {
    let (id, writes) = draft_with_pictures(
        app,
        ctx,
        REFUSES_WHILE_WORKING,
        WORKING_GROK_TRANSCRIPT,
        [320.0, height],
        size,
        1,
    );
    // Keep even the tallest panel inside the window.
    app.board.panel_mut(id).expect("panel").layout.position[1] = -80.0;
    app.panel_render_caches
        .conversation_composers
        .get_mut(&id)
        .expect("composer")
        .draft
        .set_text("")
        .expect("empty draft");
    let _ = settle(ctx, app, Vec::new());
    (id, writes)
}

fn type_four_lines(ctx: &Context, app: &mut HorizonApp) -> FullOutput {
    let _ = settle(ctx, app, vec![Event::Text("one\ntwo\nthree\nfour".into())]);
    settle(ctx, app, vec![Event::Text("x".into())])
}

fn scroll_up(ctx: &Context, app: &mut HorizonApp, id: PanelId) -> FullOutput {
    let pos = app.panel_render_caches.conversation_composers[&id]
        .last_field_screen_rect()
        .expect("field")
        .center();
    settle(
        ctx,
        app,
        vec![
            Event::PointerMoved(pos),
            Event::MouseWheel {
                source: egui::MouseWheelSource::Unknown,
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, 200.0),
                modifiers: Modifiers::NONE,
                phase: egui::TouchPhase::Move,
            },
        ],
    )
}

fn row_rect(shape: &Shape, draft: &str, index: usize) -> Option<Rect> {
    match shape {
        Shape::Text(text) if text.galley.text() == draft => {
            let row = text.galley.rows.get(index)?;
            Some(row.rect().translate(text.pos.to_vec2()))
        }
        Shape::Vec(group) => group.iter().find_map(|part| row_rect(part, draft, index)),
        _ => None,
    }
}

fn assert_line(
    ctx: &Context,
    app: &HorizonApp,
    id: PanelId,
    writes: &CapturedWrites,
    output: &FullOutput,
    expected: &str,
    index: usize,
) {
    let composer = &app.panel_render_caches.conversation_composers[&id];
    assert!(composer.has_focus(ctx));
    assert_eq!(composer.draft.text, expected);
    assert_eq!(composer.draft.attachments.len(), 1);
    assert_eq!(take_writes(writes), Vec::<Vec<u8>>::new());
    let field = composer.last_field_screen_rect().expect("field");
    let (row, clip) = output
        .shapes
        .iter()
        .find_map(|s| row_rect(&s.shape, expected, index).map(|row| (row, s.clip_rect)))
        .expect("draft row");
    let visible = field.intersect(clip).intersect(app.terminal_body_screen_rects[&id]);
    assert!(
        row.top() >= visible.top() - 1.0 && row.bottom() <= visible.bottom() + 1.0,
        "row {index} at {row:?} clipped by {visible:?}"
    );
}

#[test]
fn a_shorter_field_keeps_the_caret_line_after_a_refusal_and_an_edit() {
    for (height, size) in [(260.0, 200), (320.0, 200), (700.0, 100)] {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let (id, writes) = empty_field(&ctx, &mut app, height, size);
        let before = type_four_lines(&ctx, &mut app);
        assert_line(&ctx, &app, id, &writes, &before, DRAFT, 3);

        if height > 600.0 {
            let tall = scroll_up(&ctx, &mut app, id);
            assert_line(&ctx, &app, id, &writes, &tall, DRAFT, 0);
            assert_line(&ctx, &app, id, &writes, &tall, DRAFT, 3);
        }
        // An uninterrupted drag can change the height on every frame.
        for remaining in (0_u8..10).rev() {
            app.board.panel_mut(id).expect("panel").layout.size[1] =
                220.0 + (height - 220.0) * f32::from(remaining) / 10.0;
            let _ = super::super::frame(&ctx, &mut app, Vec::new());
        }
        let short = settle(&ctx, &mut app, vec![]);
        assert_line(&ctx, &app, id, &writes, &short, DRAFT, 3);
        let refused = settle(
            &ctx,
            &mut app,
            vec![
                key_press(Key::Enter, Modifiers::NONE),
                key_release(Key::Enter, Modifiers::NONE),
            ],
        );
        assert_line(&ctx, &app, id, &writes, &refused, DRAFT, 3);
        let after = settle(&ctx, &mut app, vec![Event::Text("y".into())]);
        assert_line(&ctx, &app, id, &writes, &after, "one\ntwo\nthree\nfourxy", 3);
    }
}

#[test]
fn a_shorter_field_preserves_manual_scrolling_until_the_next_edit() {
    for selected in [false, true] {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let (id, writes) = empty_field(&ctx, &mut app, 320.0, 200);
        let last = type_four_lines(&ctx, &mut app);
        assert_line(&ctx, &app, id, &writes, &last, DRAFT, 3);
        if selected {
            let _ = settle(
                &ctx,
                &mut app,
                vec![
                    key_press(Key::ArrowLeft, Modifiers::SHIFT),
                    key_release(Key::ArrowLeft, Modifiers::SHIFT),
                ],
            );
        }
        let first = scroll_up(&ctx, &mut app, id);
        assert_line(&ctx, &app, id, &writes, &first, DRAFT, 0);
        app.board.panel_mut(id).expect("panel").layout.size[1] = 220.0;
        let short = settle(&ctx, &mut app, vec![]);
        assert_line(&ctx, &app, id, &writes, &short, DRAFT, 0);
        let edit = settle(&ctx, &mut app, vec![Event::Text("y".into())]);
        let text = if selected {
            "one\ntwo\nthree\nfoury"
        } else {
            "one\ntwo\nthree\nfourxy"
        };
        assert_line(&ctx, &app, id, &writes, &edit, text, 3);
    }
}

#[test]
fn one_line_of_space_tracks_a_paste_and_a_newline() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (id, writes) = empty_field(&ctx, &mut app, 220.0, 200);
    let pasted = settle(&ctx, &mut app, vec![Event::Paste(DRAFT.into())]);
    assert_line(&ctx, &app, id, &writes, &pasted, DRAFT, 3);
    let newline = settle(
        &ctx,
        &mut app,
        vec![
            key_press(Key::Enter, Modifiers::SHIFT),
            key_release(Key::Enter, Modifiers::SHIFT),
        ],
    );
    assert_line(&ctx, &app, id, &writes, &newline, "one\ntwo\nthree\nfourx\n", 4);
}
