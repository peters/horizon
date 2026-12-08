//! The size of the preview window. The window follows the picture: a small picture grows to a size that a
//! person can see on a large screen, and a large picture fills most of the window of Horizon. The body keeps a
//! moderate shape, so an extreme picture does not give an extreme window.

use egui::Vec2;

/// The width of the window and the height of its body without a picture, and the least size with a picture.
/// The buttons of the footer need this width.
pub(super) const MIN_WIDTH: f32 = 760.0;
pub(super) const MIN_BODY_HEIGHT: f32 = 340.0;
/// The space between the picture and the edges of the body.
pub(super) const BODY_PADDING: f32 = 20.0;
/// The window covers at most this part of the window of Horizon in each direction.
const SCREEN_PART: f32 = 0.9;
/// The window is never narrower than this, also in a very small window of Horizon.
const SMALL_SCREEN_WIDTH: f32 = 320.0;
/// The body is never lower than this, also in a very low window of Horizon.
const SMALL_SCREEN_BODY_HEIGHT: f32 = 120.0;
/// The fitted picture shows one pixel of the file on at most this many pixels of the screen.
const MAX_FIT_SCREEN_PIXELS: f32 = 2.0;
/// The body is at least this many times as wide as it is high.
const MIN_BODY_ASPECT: f32 = 0.6;
/// The body is at most this many times as wide as it is high.
const MAX_BODY_ASPECT: f32 = 2.4;

/// The width of the window and the height of its body, in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct WindowSize {
    pub(super) width: f32,
    pub(super) body_height: f32,
}

/// The largest scale of the fitted picture, in points for one pixel of the file. A small picture grows to
/// two pixels of the screen for each pixel of the file. A picture that has the space never shows smaller than
/// one point for each pixel.
pub(super) fn max_fit(pixels_per_point: f32) -> f32 {
    (MAX_FIT_SCREEN_PIXELS / pixels_per_point.max(f32::EPSILON)).max(1.0)
}

/// The scale that fits a picture of `file` pixels in a body of `body` points, at most `max_fit`.
pub(super) fn fit(body: Vec2, file: Vec2, max_fit: f32) -> f32 {
    let room = (body - Vec2::splat(2.0 * BODY_PADDING)).max(Vec2::splat(1.0));
    let file = file.max(Vec2::splat(1.0));
    (room.x / file.x).min(room.y / file.y).min(max_fit)
}

/// The window for a picture of `picture` pixels, or for a window without a picture, in a window of Horizon of
/// `screen` points. `chrome` is the height of the window without its body.
pub(super) fn window_size(screen: Vec2, chrome: f32, picture: Option<Vec2>, max_fit: f32) -> WindowSize {
    let largest = Vec2::new(
        (screen.x * SCREEN_PART).max(SMALL_SCREEN_WIDTH),
        (screen.y * SCREEN_PART - chrome).max(SMALL_SCREEN_BODY_HEIGHT),
    );
    let least = Vec2::new(MIN_WIDTH, MIN_BODY_HEIGHT).min(largest);
    let body = picture.map_or(least, |file| {
        let shown = file * fit(largest, file, max_fit) + Vec2::splat(2.0 * BODY_PADDING);
        let mut body = shown.max(least);
        body.x = body.x.max(body.y * MIN_BODY_ASPECT);
        body.y = body.y.max(body.x / MAX_BODY_ASPECT);
        body.min(largest)
    });
    WindowSize {
        width: body.x,
        body_height: body.y,
    }
}

#[cfg(test)]
mod tests {
    use egui::Vec2;

    use super::{BODY_PADDING, MIN_BODY_HEIGHT, MIN_WIDTH, WindowSize, fit, max_fit, window_size};

    const CHROME: f32 = 168.0;
    const FIVE_K: Vec2 = Vec2::new(5_120.0, 2_880.0);
    const LAPTOP: Vec2 = Vec2::new(1_280.0, 820.0);

    fn size(screen: Vec2, picture: Option<[f32; 2]>, pixels_per_point: f32) -> WindowSize {
        window_size(screen, CHROME, picture.map(Vec2::from), max_fit(pixels_per_point))
    }

    fn near(left: f32, right: f32) -> bool {
        (left - right).abs() < 0.01
    }

    fn picture_scale(screen: Vec2, picture: [f32; 2], pixels_per_point: f32) -> f32 {
        let window = size(screen, Some(picture), pixels_per_point);
        fit(
            Vec2::new(window.width, window.body_height),
            Vec2::from(picture),
            max_fit(pixels_per_point),
        )
    }

    #[test]
    fn a_window_without_a_picture_keeps_the_least_size() {
        let least = WindowSize {
            width: MIN_WIDTH,
            body_height: MIN_BODY_HEIGHT,
        };
        assert_eq!(size(LAPTOP, None, 1.0), least);
        assert_eq!(size(FIVE_K, None, 1.0), least);
    }

    #[test]
    fn a_small_picture_on_a_large_screen_grows_to_two_screen_pixels_for_each_file_pixel() {
        let window = size(FIVE_K, Some([1_000.0, 625.0]), 1.0);
        assert!(near(window.width, 2_000.0 + 2.0 * BODY_PADDING), "{window:?}");
        assert!(near(window.body_height, 1_250.0 + 2.0 * BODY_PADDING), "{window:?}");
        assert!(near(picture_scale(FIVE_K, [1_000.0, 625.0], 1.0), 2.0));
        // At two pixels for each point the picture has the same size on the screen, at one point for each pixel.
        let dense = Vec2::new(2_560.0, 1_440.0);
        assert!(near(picture_scale(dense, [1_000.0, 625.0], 2.0), 1.0));
        assert!(near(size(dense, Some([1_000.0, 625.0]), 2.0).width, 1_040.0));
    }

    #[test]
    fn a_large_picture_fills_most_of_the_screen_and_keeps_its_shape() {
        for (screen, picture) in [(LAPTOP, [3_840.0, 2_160.0]), (FIVE_K, [16_384.0, 9_216.0])] {
            let window = size(screen, Some(picture), 1.0);
            assert!(window.width <= screen.x * 0.9, "{screen:?}: {window:?}");
            assert!(
                window.body_height + CHROME <= screen.y * 0.9 + 0.01,
                "{screen:?}: {window:?}"
            );
            let scale = picture_scale(screen, picture, 1.0);
            assert!(scale < 1.0);
            let shown = Vec2::from(picture) * scale;
            assert!(shown.x <= window.width - 2.0 * BODY_PADDING + 0.01);
            assert!(shown.y <= window.body_height - 2.0 * BODY_PADDING + 0.01);
            // The picture touches the body on one axis: no space is lost around it.
            let free = Vec2::new(window.width, window.body_height) - shown - Vec2::splat(2.0 * BODY_PADDING);
            assert!(free.x.min(free.y) < 0.01, "{screen:?}: {free:?}");
        }
    }

    #[test]
    fn an_extreme_picture_gives_a_window_of_a_moderate_shape() {
        for picture in [
            [8_000.0, 200.0],
            [300.0, 6_000.0],
            [1.0, 1.0],
            [16_384.0, 1.0],
            [1.0, 16_384.0],
        ] {
            for screen in [LAPTOP, FIVE_K] {
                let window = size(screen, Some(picture), 1.0);
                let aspect = window.width / window.body_height;
                assert!(
                    (0.6 - 0.01..=2.4 + 0.01).contains(&aspect),
                    "{picture:?} on {screen:?}: {window:?}"
                );
                assert!(window.width >= MIN_WIDTH && window.body_height >= MIN_BODY_HEIGHT);
                assert!(window.width <= screen.x * 0.9 && window.body_height + CHROME <= screen.y * 0.9 + 0.01);
                assert!(picture_scale(screen, picture, 1.0) > 0.0);
            }
        }
    }

    #[test]
    fn a_small_window_of_horizon_keeps_the_window_inside_it() {
        let small = Vec2::new(500.0, 420.0);
        let window = size(small, Some([1_920.0, 1_080.0]), 1.0);
        assert!(near(window.width, 450.0), "{window:?}");
        assert!(near(window.body_height, 420.0 * 0.9 - CHROME), "{window:?}");
        let tiny = Vec2::new(200.0, 150.0);
        assert_eq!(
            size(tiny, None, 1.0),
            WindowSize {
                width: 320.0,
                body_height: 120.0
            }
        );
    }
}
