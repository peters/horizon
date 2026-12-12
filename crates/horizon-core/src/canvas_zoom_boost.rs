//! Adaptive text scale boost that keeps text on a zoomed-out canvas readable.

/// Exponent applied to `zoom < 1.0` to compute the text boost (`zoom^-0.65`).
pub const ZOOM_BOOST_EXPONENT: f32 = 0.65;

/// Upper bound on the text boost factor (reached near zoom 0.536).
pub const ZOOM_BOOST_CAP: f32 = 1.5;

/// Returns the adaptive scale multiplier that keeps text readable on a zoomed-out canvas.
///
/// Zoom `>= 1.0` and non-finite or non-positive values return `1.0`.
/// Zoom in `(0.0, 1.0)` returns `min(zoom.powf(-0.65), 1.5)`.
#[must_use]
pub fn zoom_boost(zoom: f32) -> f32 {
    if !zoom.is_finite() || zoom <= 0.0 || zoom >= 1.0 {
        return 1.0;
    }
    zoom.powf(-ZOOM_BOOST_EXPONENT).min(ZOOM_BOOST_CAP)
}

#[cfg(test)]
mod tests {
    use super::{ZOOM_BOOST_CAP, ZOOM_BOOST_EXPONENT, zoom_boost};

    const BASE_FONT_SIZE: f32 = 13.0;

    #[test]
    fn boost_matches_expected_screen_size_table() {
        let cases = [
            (1.50_f32, 19.5_f32),
            (1.00, 13.0),
            (0.75, 11.8),
            (0.57, 10.7),
            (0.50, 9.75),
            (0.40, 7.8),
            (0.25, 4.9),
        ];
        for (zoom, expected_screen_px) in cases {
            let screen_px = BASE_FONT_SIZE * zoom * zoom_boost(zoom);
            assert!(
                (screen_px - expected_screen_px).abs() <= 0.05,
                "zoom={zoom}: screen_px={screen_px:.4}, expected={expected_screen_px:.2}"
            );
        }
    }

    #[test]
    fn screen_size_is_strictly_monotonic_in_zoom() {
        let mut prev_px = 0.0_f32;
        for step in 10..=250 {
            #[allow(clippy::cast_precision_loss)]
            let zoom = step as f32 / 100.0;
            let screen_px = BASE_FONT_SIZE * zoom * zoom_boost(zoom);
            assert!(
                screen_px > prev_px,
                "screen size must increase with zoom: zoom={zoom}, screen_px={screen_px}, prev={prev_px}"
            );
            prev_px = screen_px;
        }
    }

    #[test]
    fn boost_is_continuous_at_one_and_at_cap() {
        let eps = 1e-4_f32;
        let below_one = zoom_boost(1.0 - eps);
        let at_one = zoom_boost(1.0);
        let above_one = zoom_boost(1.0 + eps);
        assert!(
            (below_one - at_one).abs() < 1e-3,
            "discontinuity at 1.0: {below_one} vs {at_one}"
        );
        assert!((at_one - 1.0).abs() <= f32::EPSILON);
        assert!((above_one - 1.0).abs() <= f32::EPSILON);

        let cap_zoom = ZOOM_BOOST_CAP.powf(-1.0 / ZOOM_BOOST_EXPONENT);
        let below_cap = zoom_boost(cap_zoom - eps);
        let at_cap = zoom_boost(cap_zoom);
        let above_cap = zoom_boost(cap_zoom + eps);
        assert!((below_cap - ZOOM_BOOST_CAP).abs() <= f32::EPSILON);
        assert!((at_cap - ZOOM_BOOST_CAP).abs() < 1e-4);
        assert!((above_cap - ZOOM_BOOST_CAP).abs() < 1e-3);
        assert!(above_cap < ZOOM_BOOST_CAP);
    }

    #[test]
    fn boost_handles_invalid_inputs_as_one() {
        for bad in [0.0_f32, -0.5, -100.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(
                (zoom_boost(bad) - 1.0).abs() <= f32::EPSILON,
                "bad zoom {bad} must give 1.0"
            );
        }
    }
}
