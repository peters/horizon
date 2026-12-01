//! While the first start page shows, a wheel or touchpad scroll over the canvas
//! moves the page, and the canvas under it neither pans nor zooms.

use egui::{Event, Modifiers, MouseWheelSource, MouseWheelUnit, Pos2, TouchPhase, Vec2};

use super::{AppWindow, tile_rects};

const SMALL: [f32; 2] = [800.0, 600.0];
const LARGE: [f32; 2] = [1600.0, 1000.0];

#[derive(Clone, Copy, Debug, PartialEq)]
struct PageState {
    top: f32,
    pan: [f32; 2],
    zoom: f32,
}

fn page_state(window: &mut AppWindow) -> PageState {
    let shapes = window.frame(Vec::new());
    let tiles = tile_rects(&shapes);
    assert_eq!(tiles.len(), 4);
    let app = window.app();
    PageState {
        top: tiles[0].min.y,
        pan: app.canvas_view.pan_offset,
        zoom: app.canvas_view.zoom,
    }
}

fn scroll(window: &mut AppWindow, unit: MouseWheelUnit, delta: Vec2, modifiers: Modifiers) -> (PageState, PageState) {
    let before = page_state(window);
    let _ = window.frame(vec![wheel(unit, delta, modifiers)]);
    let mut after = before;
    for _ in 0..8 {
        after = page_state(window);
    }
    (before, after)
}

fn wheel(unit: MouseWheelUnit, delta: Vec2, modifiers: Modifiers) -> Event {
    Event::MouseWheel {
        source: MouseWheelSource::Wheel,
        unit,
        delta,
        phase: TouchPhase::Move,
        modifiers,
    }
}

#[test]
fn the_wheel_moves_the_page_and_leaves_the_canvas_alone() {
    let mut window = AppWindow::new(SMALL);
    for (unit, delta) in [
        (MouseWheelUnit::Line, Vec2::new(0.0, -3.0)),
        (MouseWheelUnit::Line, Vec2::new(0.0, 3.0)),
        (MouseWheelUnit::Point, Vec2::new(0.0, -120.0)),
        (MouseWheelUnit::Point, Vec2::new(0.0, 120.0)),
    ] {
        let (before, after) = scroll(&mut window, unit, delta, Modifiers::NONE);
        let moved = after.top - before.top;
        assert!(if delta.y < 0.0 { moved < -1.0 } else { moved > 1.0 });
        assert_eq!((after.pan, after.zoom), (before.pan, before.zoom));
    }
}

#[test]
fn the_wheel_moves_nothing_when_the_page_fits() {
    let mut window = AppWindow::new(LARGE);
    for (unit, delta) in [
        (MouseWheelUnit::Line, Vec2::new(0.0, -3.0)),
        (MouseWheelUnit::Line, Vec2::new(0.0, 3.0)),
        (MouseWheelUnit::Point, Vec2::new(0.0, -120.0)),
    ] {
        let (before, after) = scroll(&mut window, unit, delta, Modifiers::NONE);
        assert_eq!(after, before);
    }
}

#[test]
fn a_horizontal_or_a_zoom_wheel_moves_nothing() {
    let mut window = AppWindow::new(SMALL);
    for (delta, modifiers) in [
        (Vec2::new(-120.0, 0.0), Modifiers::NONE),
        (Vec2::new(0.0, -120.0), Modifiers::CTRL),
        (Vec2::new(0.0, -3.0), Modifiers::CTRL),
    ] {
        let (before, after) = scroll(&mut window, MouseWheelUnit::Point, delta, modifiers);
        assert_eq!(after, before);
    }
}

#[test]
fn the_middle_of_the_page_is_inside_the_canvas() {
    let mut window = AppWindow::new(SMALL);
    let canvas = window.app().canvas_rect(window.ctx());
    let shapes = window.frame(Vec::new());
    let point: Pos2 = canvas.center();
    let block = tile_rects(&shapes)
        .into_iter()
        .reduce(egui::Rect::union)
        .expect("the page paints its tiles");
    assert!(canvas.contains(point) && block.expand(0.6).contains(point));
}
