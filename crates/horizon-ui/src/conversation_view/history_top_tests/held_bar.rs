//! A held scroll bar alone decides the place, and the **Jump to live** strip waits for
//! the release (`CONV-315`).

use super::*;

impl Fixture {
    fn in_the_middle() -> Self {
        let mut fixture = Self::new(true);
        fixture.wheel(3_000.0);
        fixture.frames(60);
        assert!(!fixture.view.is_following_tail() && fixture.shows_jump_to_live());
        fixture
    }

    fn shows_jump_to_live(&self) -> bool {
        self.view.last_jump_to_live_rect().is_some()
    }

    fn move_to(&mut self, pos: Pos2) {
        let _ = self.frame(vec![Event::PointerMoved(pos)]);
    }

    /// Take the thumb and move it in ten frames to the end of the bar.
    fn drag_to_the_end(&mut self) -> Pos2 {
        let (bar, from) = self.take_thumb();
        let end = pos2(from.x, bar.bottom() - 1.0);
        for step in 1..=10_u8 {
            self.move_to(from.lerp(end, f32::from(step) / 10.0));
        }
        end
    }

    /// Release the bar and let the view rest.
    fn release(&mut self, pos: Pos2) {
        self.button(pos, false);
        let _ = self.frame(vec![Event::PointerGone]);
        self.frames(60);
    }

    fn assert_follows_a_new_message(&mut self) {
        assert!(self.view.is_following_tail() && !self.shows_jump_to_live());
        self.doc = make_doc_of(FIRST_LOADED_BLOCK..=LAST_BLOCK + 6, 2);
        self.frames(10);
        assert!(self.view.is_following_tail());
        let left = self.above_the_end() - self.view.last_layout().scroll_rect.height();
        assert!(left.abs() <= 1.0, "{left} points of the new text are below the view");
    }
}

#[test]
fn a_movement_after_the_end_of_the_bar_keeps_the_live_end() {
    let _theme = with_theme(ResolvedTheme::Dark);
    for more in [Vec2::new(1.0, 0.0), Vec2::new(0.0, 1.0), Vec2::new(0.0, 40.0)] {
        let mut fixture = Fixture::in_the_middle();
        let end = fixture.drag_to_the_end();
        assert!(fixture.view.is_following_tail());
        for part in [0.5, 1.0] {
            fixture.move_to(end + more * part);
            assert!(fixture.view.is_following_tail(), "a movement of {more:?} left the end");
        }
        fixture.release(end + more);
        fixture.assert_follows_a_new_message();
    }
}

#[test]
fn a_release_in_the_frame_of_a_movement_keeps_the_live_end() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut fixture = Fixture::in_the_middle();
    let end = fixture.drag_to_the_end() + Vec2::new(1.0, 0.0);
    let _ = fixture.frame(vec![
        Event::PointerMoved(end),
        Event::PointerButton {
            pos: end,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        },
    ]);
    fixture.frames(10);
    fixture.assert_follows_a_new_message();
}

#[test]
fn a_slow_drag_back_up_from_the_end_moves_the_text_with_the_pointer() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut fixture = Fixture::in_the_middle();
    let mut pos = fixture.drag_to_the_end();
    // Past the end, the pointer keeps the thumb at the end. Find the first movement of the text.
    let mut last = fixture.view.scroll_offset_y();
    let mut moves = 0;
    for _ in 0..60 {
        pos.y -= 1.0;
        let layout = fixture.view.last_layout();
        let rate = layout.actual_content_height / layout.scroll_rect.height();
        fixture.move_to(pos);
        let now = fixture.view.scroll_offset_y();
        assert!(
            (-1.0..=1.5 * rate).contains(&(last - now)),
            "one point of the pointer moved the text from {last} to {now}, not by {rate}"
        );
        moves += usize::from(last - now > 1.0);
        last = now;
    }
    assert!(moves > 30, "the text moved in {moves} frames");
    fixture.release(pos);
    assert!((fixture.view.scroll_offset_y() - last).abs() <= 1.0);
    assert!(!fixture.view.is_following_tail() && fixture.shows_jump_to_live());
}

#[test]
fn a_drag_up_from_the_live_end_shows_jump_to_live_after_the_release() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut fixture = Fixture::new(true);
    let height = fixture.view.last_layout().scroll_rect.height();
    let id = fixture.view.last_scroll_area_id_for_test().expect("scroll area");
    let bar = fixture.ctx.read_response(id.with(1usize)).expect("scroll bar").rect;
    let mut pos = pos2(bar.center().x, bar.bottom() - 4.0);
    fixture.move_to(pos);
    fixture.button(pos, true);
    for _ in 0..10 {
        pos.y -= 10.0;
        fixture.move_to(pos);
        assert!(!fixture.shows_jump_to_live());
        assert!((fixture.view.last_layout().scroll_rect.height() - height).abs() < f32::EPSILON);
    }
    let place = fixture.view.scroll_offset_y();
    let release = fixture.frame(vec![Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    }]);
    // Without this frame the button appears only at the next input.
    assert_eq!(release, Duration::ZERO, "the release must ask for a frame");
    fixture.release(pos);
    assert!(!fixture.view.is_following_tail() && fixture.shows_jump_to_live());
    assert!(fixture.view.last_layout().scroll_rect.height() < height);
    assert!((fixture.view.scroll_offset_y() - place).abs() <= 1.0);
}

#[test]
fn a_wheel_movement_from_before_the_drag_does_not_leave_the_live_end() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut fixture = Fixture::in_the_middle();
    fixture.wheel(2_000.0);
    let end = fixture.drag_to_the_end();
    assert!(
        fixture.ctx.input(egui::InputState::is_scrolling),
        "the wheel movement must continue during the drag"
    );
    fixture.release(end);
    fixture.assert_follows_a_new_message();
    // A new movement of the wheel works at once.
    fixture.wheel(400.0);
    fixture.frames(30);
    assert!(!fixture.view.is_following_tail());
}
