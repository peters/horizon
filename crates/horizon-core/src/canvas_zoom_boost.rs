//! Adaptive text scale boost that keeps text on a zoomed-out canvas readable.

/// Exponent applied to `zoom < 1.0` to compute the text boost (`zoom^-0.65`).
pub const ZOOM_BOOST_EXPONENT: f32 = 0.65;

/// Upper bound on the text boost factor (reached near zoom 0.536).
pub const ZOOM_BOOST_CAP: f32 = 1.5;

/// Base height of panel head row 1 (title, status, close) in canvas points.
pub const PANEL_HEAD_ROW1_HEIGHT: f32 = 40.0;

/// Base height of panel head row 2 (view tabs, tools) in canvas points.
pub const PANEL_HEAD_ROW2_HEIGHT: f32 = 36.0;

/// Inner padding around a panel body in canvas points.
pub const PANEL_BODY_PADDING: f32 = 8.0;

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

/// Returns the panel chrome boost factor for `zoom` when `enabled` is true, or `1.0` otherwise.
#[must_use]
pub fn panel_chrome_boost(zoom: f32, enabled: bool) -> f32 {
    if enabled { zoom_boost(zoom) } else { 1.0 }
}

/// Sanitizes a panel chrome boost factor so non-finite or sub-unity inputs fall back to `1.0`.
#[must_use]
pub fn sanitize_chrome_boost(boost: f32) -> f32 {
    if boost.is_finite() && boost >= 1.0 { boost } else { 1.0 }
}

/// Vertical chrome heights (in canvas points) for a panel at a given `boost`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelChromeHeights {
    pub row1: f32,
    pub row2: f32,
    pub head: f32,
    pub goal: f32,
    pub prompt_bar: f32,
}

impl PanelChromeHeights {
    /// Computes boosted vertical chrome heights from base (unboosted) inset heights.
    #[must_use]
    pub fn new(has_row2: bool, base_goal_height: f32, base_prompt_bar_height: f32, boost: f32) -> Self {
        let boost = sanitize_chrome_boost(boost);
        let row1 = PANEL_HEAD_ROW1_HEIGHT * boost;
        let row2 = if has_row2 { PANEL_HEAD_ROW2_HEIGHT * boost } else { 0.0 };
        let head = row1 + row2;
        let goal = base_goal_height.max(0.0) * boost;
        let prompt_bar = base_prompt_bar_height.max(0.0) * boost;
        Self {
            row1,
            row2,
            head,
            goal,
            prompt_bar,
        }
    }
}

/// Returns the total panel head height (in canvas points) for `has_row2` and `boost`.
#[must_use]
pub fn panel_head_height(has_row2: bool, boost: f32) -> f32 {
    PanelChromeHeights::new(has_row2, 0.0, 0.0, boost).head
}

/// Computes the panel body size `[width, height]` in canvas points from the outer
/// panel size, row-2 presence, base vertical insets, and chrome `boost`.
///
/// The outer panel size on the canvas does not change; the boosted head, goal
/// strip, and bottom prompt bar take their scaled heights and the body receives
/// the remaining height.
#[must_use]
pub fn panel_body_size(
    panel_size: [f32; 2],
    has_row2: bool,
    base_goal_height: f32,
    base_prompt_bar_height: f32,
    boost: f32,
) -> [f32; 2] {
    let heights = PanelChromeHeights::new(has_row2, base_goal_height, base_prompt_bar_height, boost);
    let body_width = (panel_size[0] - PANEL_BODY_PADDING * 2.0).max(0.0);
    let body_top = heights.head + heights.goal + PANEL_BODY_PADDING;
    let body_bottom = (panel_size[1] - heights.prompt_bar - PANEL_BODY_PADDING).max(body_top);
    [body_width, (body_bottom - body_top).max(0.0)]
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

    #[test]
    fn panel_chrome_boost_respects_enabled_flag_and_unity_at_or_above_one() {
        assert!((super::panel_chrome_boost(0.57, true) - zoom_boost(0.57)).abs() <= f32::EPSILON);
        assert!((super::panel_chrome_boost(0.57, false) - 1.0).abs() <= f32::EPSILON);
        assert!((super::panel_chrome_boost(1.0, true) - 1.0).abs() <= f32::EPSILON);
        assert!((super::panel_chrome_boost(1.5, true) - 1.0).abs() <= f32::EPSILON);
    }

    #[test]
    fn panel_chrome_heights_and_body_size_scale_with_boost_and_preserve_outer_size() {
        let outer = [820.0_f32, 680.0];
        let base_goal = 26.0;
        let base_prompt = 46.0;

        for has_row2 in [false, true] {
            let unboosted_h = super::PanelChromeHeights::new(has_row2, base_goal, base_prompt, 1.0);
            let unboosted_body = super::panel_body_size(outer, has_row2, base_goal, base_prompt, 1.0);
            let expected_head = if has_row2 {
                super::PANEL_HEAD_ROW1_HEIGHT + super::PANEL_HEAD_ROW2_HEIGHT
            } else {
                super::PANEL_HEAD_ROW1_HEIGHT
            };
            assert!((unboosted_h.head - expected_head).abs() <= f32::EPSILON);
            assert!(
                (unboosted_h.head
                    + unboosted_h.goal
                    + unboosted_h.prompt_bar
                    + unboosted_body[1]
                    + super::PANEL_BODY_PADDING * 2.0
                    - outer[1])
                    .abs()
                    <= 1e-4
            );

            let boost = zoom_boost(0.57);
            let boosted_h = super::PanelChromeHeights::new(has_row2, base_goal, base_prompt, boost);
            let boosted_body = super::panel_body_size(outer, has_row2, base_goal, base_prompt, boost);
            assert!((boosted_h.row1 - super::PANEL_HEAD_ROW1_HEIGHT * boost).abs() <= 1e-4);
            assert!((boosted_h.head - expected_head * boost).abs() <= 1e-4);
            assert!((boosted_h.goal - base_goal * boost).abs() <= 1e-4);
            assert!((boosted_h.prompt_bar - base_prompt * boost).abs() <= 1e-4);
            assert!((boosted_body[0] - unboosted_body[0]).abs() <= f32::EPSILON);
            assert!(boosted_body[1] < unboosted_body[1]);
            assert!(
                (boosted_h.head
                    + boosted_h.goal
                    + boosted_h.prompt_bar
                    + boosted_body[1]
                    + super::PANEL_BODY_PADDING * 2.0
                    - outer[1])
                    .abs()
                    <= 1e-4
            );
        }
    }

    #[test]
    fn panel_body_size_clamps_to_zero_when_boosted_chrome_exceeds_short_panel() {
        let tiny = [300.0_f32, 80.0];
        let body = super::panel_body_size(tiny, true, 26.0, 46.0, ZOOM_BOOST_CAP);
        assert!((body[0] - (300.0 - super::PANEL_BODY_PADDING * 2.0)).abs() <= f32::EPSILON);
        assert!(body[1].abs() <= f32::EPSILON);
    }
}
