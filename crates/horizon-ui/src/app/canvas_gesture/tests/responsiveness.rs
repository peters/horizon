use super::*;

#[test]
fn continuous_motion_after_a_modified_click_does_not_delay_typing() {
    let mut gesture = CanvasGesture::default();
    let pos = Pos2::new(300.0, 300.0);
    feed(&mut gesture, 1.0, vec![button(pos, true)]);
    feed(&mut gesture, 1.05, vec![button(pos, false)]);
    let release = Event::ModifiersChanged(egui::Modifiers::NONE);
    let click = feed(&mut gesture, 1.06, vec![release.clone()]);
    assert_eq!(click.events, [button(pos, true), button(pos, false)]);

    let mut now = 1.06;
    let mut expected = vec![release];
    for index in 1_u16..=240 {
        // Vary the redraw interval, including a slow redraw while the pointer moves.
        now += match index {
            60 => 0.18,
            even if even.is_multiple_of(2) => 0.008,
            _ => 0.016,
        };
        let mut events = vec![Event::PointerMoved(pos + egui::vec2(f32::from(index), 0.0))];
        if index % 20 == 0 {
            events.push(Event::Text(index.to_string()));
        }
        expected.extend_from_slice(&events);
        let delivered = feed(&mut gesture, now, events);
        assert_eq!(delivered.events, expected, "input fell behind on redraw {index}");
        expected.clear();
        assert!(gesture.queued.is_empty());
    }
    assert!(gesture.delivery.is_none());
}

#[test]
fn live_motion_and_text_between_late_clicks_preserve_click_spacing() {
    let mut gesture = CanvasGesture::default();
    let pos = Pos2::new(300.0, 300.0);
    let click = plain_click(pos).to_vec();
    let motion = Event::PointerMoved(pos + egui::vec2(12.0, 0.0));
    let text = Event::Text("x".into());
    gesture.queued.push_back(Frame {
        time: 1.0,
        events: click.clone(),
    });
    assert_eq!(feed(&mut gesture, 1.2, vec![]).events, click);
    assert_eq!(feed(&mut gesture, 1.21, vec![motion.clone()]).events, [motion]);
    assert_eq!(feed(&mut gesture, 1.22, vec![text.clone()]).events, [text]);

    // The second click came 400 ms after the first. Keep them separate even
    // though the first reached the UI only 200 ms ago.
    assert_eq!(feed(&mut gesture, 1.4, click.clone()).events, []);
    assert_eq!(feed(&mut gesture, 1.59, vec![]).events, []);
    assert_eq!(feed(&mut gesture, 1.6, vec![]).events, click);
}

#[test]
fn a_queued_press_keeps_its_own_hit_test_before_following_motion() {
    let mut gesture = CanvasGesture::default();
    let pos = Pos2::new(300.0, 300.0);
    let [press, release] = plain_click(pos);
    let motion = Event::PointerMoved(pos + egui::vec2(12.0, 0.0));
    gesture.queued.push_back(Frame {
        time: 1.0,
        events: vec![press.clone()],
    });
    assert_eq!(feed(&mut gesture, 1.1, vec![motion.clone()]).events, [press]);
    assert_eq!(feed(&mut gesture, 1.11, vec![]).events, [motion]);
    assert_eq!(feed(&mut gesture, 1.12, vec![release.clone()]).events, []);
    assert_eq!(feed(&mut gesture, 1.22, vec![]).events, [release]);
    assert!(!gesture.forwarded_down);
}
