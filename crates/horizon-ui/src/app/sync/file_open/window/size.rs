//! Sizing in points. The media window follows the host, while the picture retains its own proportions.

use egui::{Rect, Vec2};

use super::CHROME_HEIGHT;

/// The space between the fitted picture and the edges of the body.
pub(super) const BODY_PADDING: f32 = 20.0;
const SCREEN_PART: f32 = 0.9;
/// The largest number of points for one pixel of the file.
pub(super) const MAX_SCALE: f32 = 8.0;
const MAX_FIT_SCREEN_PIXELS: f32 = 2.0;
const CARD: Vec2 = Vec2::new(762.0, 340.0 + CHROME_HEIGHT);

/// Include the border in both dimensions, so even a portrait picture in a wide window has room to pan.
pub(super) fn window_rect(screen: Rect, media: bool) -> Rect {
    let available = screen.size() * SCREEN_PART;
    let size = if media { available } else { available.min(CARD) };
    Rect::from_center_size(screen.center(), size)
}

/// Limit enlargement of small files to two physical pixels per source pixel or one point, whichever is larger.
pub(super) fn fit(body: Vec2, file: Vec2, pixels_per_point: f32) -> f32 {
    let room = (body - Vec2::splat(2.0 * BODY_PADDING)).max(Vec2::splat(1.0));
    let max_fit = (MAX_FIT_SCREEN_PIXELS / pixels_per_point.max(f32::EPSILON)).clamp(1.0, MAX_SCALE);
    (room.x / file.x).min(room.y / file.y).min(max_fit)
}

#[cfg(test)]
mod tests {
    use egui::{Pos2, Rect, Vec2, vec2};

    use super::{BODY_PADDING, CARD, CHROME_HEIGHT, fit, window_rect};

    #[test]
    fn picture_preview_tracks_both_host_dimensions_including_the_border() {
        for screen in [
            vec2(5120.0, 2880.0),
            vec2(800.0, 1280.0),
            vec2(800.0, 600.0),
            vec2(500.0, 420.0),
        ] {
            let host = Rect::from_min_size(Pos2::new(30.0, 80.0), screen);
            let window = window_rect(host, true);
            assert!((window.center() - host.center()).length() < 0.01);
            assert!((window.size() - screen * 0.9).length() < 0.01);
            let card = window_rect(host, false);
            assert!((card.size() - (screen * 0.9).min(CARD)).length() < 0.01);
            let body = window.size() - vec2(2.0, CHROME_HEIGHT);
            for file in [
                vec2(742.0, 1210.0),
                vec2(8000.0, 200.0),
                vec2(1.0, 16384.0),
                vec2(1.0, 1.0),
            ] {
                let shown = file * fit(body, file, 1.0);
                let free = body - shown - Vec2::splat(2.0 * BODY_PADDING);
                assert!(free.min_elem() > -0.01, "{window:?} {file:?}");
                assert!(free.min_elem() < 0.01 || shown == file * 2.0);
            }
        }
    }

    #[test]
    fn picture_preview_keeps_the_small_picture_limit_on_dense_displays() {
        for (density, scale) in [(1.0, 2.0), (2.0, 1.0), (3.0, 1.0)] {
            assert!((fit(vec2(720.0, 372.0), vec2(64.0, 32.0), density) - scale).abs() < 0.01);
        }
    }
}
