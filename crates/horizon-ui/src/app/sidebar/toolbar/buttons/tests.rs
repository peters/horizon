use egui::{Context, Event, Key, Modifiers, PointerButton, Popup, RawInput, Rect, pos2};

use crate::app::HorizonApp;
use crate::app::test_support::test_app;
use crate::test_egui::DiscardTextures;

fn escape(pressed: bool, repeat: bool) -> Event {
    Event::Key {
        key: Key::Escape,
        physical_key: Some(Key::Escape),
        pressed,
        repeat,
        modifiers: Modifiers::NONE,
    }
}

fn frame(app: &mut HorizonApp, ctx: &Context, events: Vec<Event>) -> Vec<Event> {
    let input = RawInput {
        events,
        screen_rect: Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(900.0, 600.0))),
        ..RawInput::default()
    };
    let _ = ctx
        .run_ui(input, |ui| {
            app.filter_held_navigation_keys(ctx);
            // The canvas collects terminal input before the toolbar renders.
            let events = ctx.input(|i| i.events.clone());
            app.terminal_keyboard_events = app.terminal_events_for_viewport(ctx, &events);
            app.render_toolbar(ui.ctx());
        })
        .discard_textures();
    app.terminal_keyboard_events
        .iter()
        .filter(|e| matches!(e.event, Event::Key { .. } | Event::Text(_)))
        .map(|e| e.event.clone())
        .collect()
}

fn open_menu(app: &mut HorizonApp, ctx: &Context) {
    let pos = pos2(845.0, 23.0);
    frame(app, ctx, vec![]);
    frame(app, ctx, vec![Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        let click = Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(app, ctx, vec![Event::PointerMoved(pos), click]);
    }
    assert!(Popup::is_any_open(ctx));
}

#[test]
fn menu_dismissal_keeps_escape_out_of_the_terminal_until_release() {
    let (_temp, mut app) = test_app();
    let ctx = Context::default();
    open_menu(&mut app, &ctx);
    let text = Event::Text("x".into());
    let sent = frame(&mut app, &ctx, vec![escape(true, false), text.clone()]);
    assert!(!Popup::is_any_open(&ctx));
    assert!(!ctx.input(|i| i.key_pressed(Key::Escape)));
    assert_eq!(sent, [text]);
    assert_eq!(frame(&mut app, &ctx, vec![escape(true, true)]), []);
    assert_eq!(frame(&mut app, &ctx, vec![escape(false, false)]), []);
    let next = vec![escape(true, false), escape(false, false)];
    assert_eq!(frame(&mut app, &ctx, next.clone()), next);
}

#[test]
fn second_escape_in_the_same_frame_still_reaches_the_terminal() {
    let (_temp, mut app) = test_app();
    let ctx = Context::default();
    open_menu(&mut app, &ctx);
    let tap = vec![escape(true, false), escape(false, false)];
    let events = [tap.as_slice(), tap.as_slice()].concat();
    assert_eq!(frame(&mut app, &ctx, events), tap);
    assert!(!Popup::is_any_open(&ctx));
}

#[test]
fn older_key_up_cannot_unmask_the_menu_dismissal() {
    let (_temp, mut app) = test_app();
    let ctx = Context::default();
    open_menu(&mut app, &ctx);
    let release = escape(false, false);
    let sent = frame(&mut app, &ctx, vec![release.clone(), escape(true, false)]);
    assert!(!Popup::is_any_open(&ctx));
    assert_eq!(sent, [release]);
    assert!(!ctx.input(|i| i.key_pressed(Key::Escape)));
    assert_eq!(frame(&mut app, &ctx, vec![escape(false, false)]), []);
}
