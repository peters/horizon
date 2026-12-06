//! Single source of truth for sidebar attention colors, painted marks, and
//! row tinting across workspace rows, panel rows, Threads marks, and machine
//! session rows.

use std::f32::consts::TAU;
use std::time::Duration;

use egui::{Color32, Pos2, Stroke, pos2};
use horizon_core::Attention;
use horizon_core::machine_watch::WatchedAgentState;

use crate::theme::{self, ResolvedTheme};

use super::text;

/// Painted mark box side on panel rows.
pub(super) const PANEL_MARK_BOX: f32 = 13.0;
/// Painted mark box side on workspace row count items and Threads group headers.
pub(super) const WORKSPACE_MARK_BOX: f32 = 8.0;
/// Painted mark box side on compact machine session sub-rows.
pub(super) const SESSION_MARK_BOX: f32 = 11.0;

const WORKING_STROKE: f32 = 1.5;
const COMPACT_WORKING_STROKE: f32 = 1.35;
const IDLE_STROKE: f32 = 1.25;
const WORKING_STEP_COUNT: u8 = 8;
const WORKING_STEP_DURATION: Duration = Duration::from_millis(500);
const WORKING_CYCLE_SECS: f64 = 4.0;
const ARC_SWEEP: f32 = TAU * 0.30;
const ARC_SEGMENTS: usize = 10;
const WORKING_BASE_RING_ALPHA: u8 = 80;
const BACKGROUND_ALPHA_DARK: u8 = 150;
const BACKGROUND_ALPHA_LIGHT: u8 = 200;
const NEEDS_YOU_CARD_TINT: f32 = 0.12;
const NEEDS_YOU_CARD_HOVER_TINT: f32 = 0.18;

/// Painted shape for an [`Attention`] state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MarkShape {
    /// Filled circle with a surface-cutout `!`.
    NeedsYou,
    /// Ring (stroke 1.5) with a filled center dot; turns when animation is allowed.
    Working,
    /// Static ring with a filled center dot, no turning.
    Background,
    /// Filled circle with a surface-cutout check.
    Done,
    /// Small hollow ring.
    Idle,
}

/// Color, painted shape, and optional state word for one [`Attention`] state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct StateStyle {
    pub(super) mark_color: Color32,
    pub(super) word_color: Color32,
    pub(super) shape: MarkShape,
    pub(super) word: Option<&'static str>,
}

/// Maps a remote machine [`WatchedAgentState`] onto the shared [`Attention`] table.
pub(super) const fn from_watched(state: WatchedAgentState) -> Attention {
    match state {
        WatchedAgentState::NeedsYou => Attention::NeedsYou,
        WatchedAgentState::Done => Attention::Done,
        WatchedAgentState::Working => Attention::Working,
        WatchedAgentState::Idle => Attention::Idle,
    }
}

/// Resolves the mark color, contrast-safe word color, painted shape, and label
/// for `attention` under the active theme.
pub(super) fn style(attention: Attention) -> StateStyle {
    let light = theme::current_theme() == ResolvedTheme::Light;
    match attention {
        Attention::NeedsYou => {
            let mark_color = theme::PALETTE_YELLOW();
            let word_color = if light {
                theme::blend(mark_color, theme::FG(), 0.16)
            } else {
                mark_color
            };
            StateStyle {
                mark_color,
                word_color,
                shape: MarkShape::NeedsYou,
                word: attention.word(),
            }
        }
        Attention::Working => {
            let mark_color = theme::PALETTE_GREEN();
            let word_color = if light {
                theme::blend(mark_color, theme::FG(), 0.10)
            } else {
                mark_color
            };
            StateStyle {
                mark_color,
                word_color,
                shape: MarkShape::Working,
                word: attention.word(),
            }
        }
        Attention::Background => {
            let alpha = if light {
                BACKGROUND_ALPHA_LIGHT
            } else {
                BACKGROUND_ALPHA_DARK
            };
            let mark_color = theme::alpha(theme::PALETTE_GREEN(), alpha);
            let word_color = if light { text::secondary() } else { mark_color };
            StateStyle {
                mark_color,
                word_color,
                shape: MarkShape::Background,
                word: attention.word(),
            }
        }
        Attention::Done => {
            let color = theme::ACCENT();
            StateStyle {
                mark_color: color,
                word_color: color,
                shape: MarkShape::Done,
                word: attention.word(),
            }
        }
        Attention::Idle => StateStyle {
            mark_color: theme::FG_DIM(),
            word_color: text::secondary(),
            shape: MarkShape::Idle,
            word: None,
        },
    }
}

/// Card background tint for a `NeedsYou` row. No other attention state gets a
/// card tint.
pub(super) fn needs_you_card_fill(hovered: bool) -> Color32 {
    let amount = if hovered {
        NEEDS_YOU_CARD_HOVER_TINT
    } else {
        NEEDS_YOU_CARD_TINT
    };
    theme::blend(theme::PANEL_BG_ALT(), theme::PALETTE_YELLOW(), amount)
}

/// Paints the attention mark centered at `center` inside a `box_side` square.
///
/// Allocation-free on the render hot path. When `attention` is
/// [`Attention::Working`], the window is focused, and egui animations are
/// enabled (`ui.style().animation_time > 0.0`), draws a stepped turning arc
/// (8 positions, one step every 500 ms derived from frame time) and schedules
/// the next repaint at [`WORKING_STEP_DURATION`].
pub(super) fn paint_mark(ui: &egui::Ui, center: Pos2, box_side: f32, attention: Attention) {
    let resolved = style(attention);
    let painter = ui.painter();
    match resolved.shape {
        MarkShape::NeedsYou => paint_needs_you(painter, center, box_side, resolved.mark_color),
        MarkShape::Working => paint_working(ui, painter, center, box_side, resolved.mark_color, true),
        MarkShape::Background => paint_working(ui, painter, center, box_side, resolved.mark_color, false),
        MarkShape::Done => paint_done(painter, center, box_side, resolved.mark_color),
        MarkShape::Idle => paint_idle(painter, center, box_side, resolved.mark_color),
    }
}

/// Formats `value` as ASCII decimal digits into a caller-provided stack buffer
/// without heap allocation.
pub(super) fn format_count(mut value: usize, buf: &mut [u8; 20]) -> &str {
    let mut index = buf.len();
    loop {
        index -= 1;
        buf[index] = b'0' + u8::try_from(value % 10).unwrap_or(0);
        value /= 10;
        if value == 0 {
            break;
        }
    }
    std::str::from_utf8(&buf[index..]).unwrap_or("0")
}

fn cutout_color() -> Color32 {
    theme::PANEL_BG()
}

fn paint_needs_you(painter: &egui::Painter, center: Pos2, box_side: f32, color: Color32) {
    let radius = (box_side * 0.43).max(2.5);
    painter.circle_filled(center, radius, color);

    let cutout = cutout_color();
    let stem_w = (radius * 0.29).clamp(1.1, 1.7);
    let stem_top = center.y - radius * 0.54;
    let stem_bot = center.y + radius * 0.10;
    painter.line_segment(
        [pos2(center.x, stem_top), pos2(center.x, stem_bot)],
        Stroke::new(stem_w, cutout),
    );
    let dot_r = (radius * 0.18).max(0.75);
    painter.circle_filled(pos2(center.x, center.y + radius * 0.48), dot_r, cutout);
}

fn paint_done(painter: &egui::Painter, center: Pos2, box_side: f32, color: Color32) {
    let radius = (box_side * 0.43).max(2.5);
    painter.circle_filled(center, radius, color);

    let cutout = cutout_color();
    let stroke_w = (radius * 0.28).clamp(1.1, 1.7);
    let stroke = Stroke::new(stroke_w, cutout);
    let p0 = pos2(center.x - radius * 0.46, center.y + radius * 0.04);
    let p1 = pos2(center.x - radius * 0.10, center.y + radius * 0.38);
    let p2 = pos2(center.x + radius * 0.48, center.y - radius * 0.36);
    painter.line_segment([p0, p1], stroke);
    painter.line_segment([p1, p2], stroke);
}

fn paint_working(
    ui: &egui::Ui,
    painter: &egui::Painter,
    center: Pos2,
    box_side: f32,
    color: Color32,
    allow_turn: bool,
) {
    let radius = (box_side * 0.37).max(2.2);
    let stroke_w = if box_side >= 10.0 {
        WORKING_STROKE
    } else {
        COMPACT_WORKING_STROKE
    };
    let dot_r = (radius * 0.34).clamp(1.0, 1.8);
    let (window_focused, time) = ui.input(|input| (input.focused, input.time));
    let animate = allow_turn && window_focused && ui.style().animation_time > 0.0;

    if animate {
        ui.ctx().request_repaint_after(WORKING_STEP_DURATION);
        let base_color = theme::alpha(color, WORKING_BASE_RING_ALPHA);
        painter.circle_stroke(center, radius, Stroke::new(stroke_w, base_color));
        paint_turning_arc(painter, center, radius, stroke_w, color, working_step(time));
    } else {
        painter.circle_stroke(center, radius, Stroke::new(stroke_w, color));
    }
    painter.circle_filled(center, dot_r, color);
}

fn working_step(time_secs: f64) -> u8 {
    if !time_secs.is_finite() {
        return 0;
    }
    let cycle_ms = Duration::from_secs_f64(time_secs.rem_euclid(WORKING_CYCLE_SECS)).as_millis();
    let step = (cycle_ms / WORKING_STEP_DURATION.as_millis()) % u128::from(WORKING_STEP_COUNT);
    u8::try_from(step).unwrap_or(0)
}

fn paint_turning_arc(painter: &egui::Painter, center: Pos2, radius: f32, stroke_w: f32, color: Color32, step: u8) {
    let start_angle = f32::from(step) * (TAU / f32::from(WORKING_STEP_COUNT));
    let stroke = Stroke::new(stroke_w, color);

    let mut prev = pos2(
        center.x + start_angle.cos() * radius,
        center.y + start_angle.sin() * radius,
    );
    for segment in 1..=ARC_SEGMENTS {
        #[allow(clippy::cast_precision_loss)]
        let frac = segment as f32 / ARC_SEGMENTS as f32;
        let angle = start_angle + frac * ARC_SWEEP;
        let next = pos2(center.x + angle.cos() * radius, center.y + angle.sin() * radius);
        painter.line_segment([prev, next], stroke);
        prev = next;
    }
}

fn paint_idle(painter: &egui::Painter, center: Pos2, box_side: f32, color: Color32) {
    let radius = (box_side * 0.28).max(2.0);
    painter.circle_stroke(center, radius, Stroke::new(IDLE_STROKE, color));
}

#[cfg(test)]
mod tests {
    use horizon_core::Attention;

    use crate::test_egui::DiscardTextures;
    use crate::theme::{self, ResolvedTheme};

    use super::{
        BACKGROUND_ALPHA_DARK, BACKGROUND_ALPHA_LIGHT, MarkShape, PANEL_MARK_BOX, WORKING_STEP_DURATION,
        WORKSPACE_MARK_BOX, cutout_color, format_count, needs_you_card_fill, paint_mark, style, working_step,
    };

    #[test]
    fn needs_you_style_uses_yellow_mark_and_label() {
        theme::set_theme(ResolvedTheme::Dark);
        let resolved = style(Attention::NeedsYou);
        assert_eq!(resolved.mark_color, theme::PALETTE_YELLOW());
        assert_eq!(resolved.word_color, theme::PALETTE_YELLOW());
        assert_eq!(resolved.shape, MarkShape::NeedsYou);
        assert_eq!(resolved.word, Some("Needs you"));
    }

    #[test]
    fn working_style_uses_green_ring_and_label() {
        theme::set_theme(ResolvedTheme::Dark);
        let resolved = style(Attention::Working);
        assert_eq!(resolved.mark_color, theme::PALETTE_GREEN());
        assert_eq!(resolved.word_color, theme::PALETTE_GREEN());
        assert_eq!(resolved.shape, MarkShape::Working);
        assert_eq!(resolved.word, Some("Working"));
    }

    #[test]
    fn background_style_uses_muted_green_static_ring_and_label() {
        theme::set_theme(ResolvedTheme::Dark);
        let resolved = style(Attention::Background);
        assert_eq!(
            resolved.mark_color,
            theme::alpha(theme::PALETTE_GREEN(), BACKGROUND_ALPHA_DARK)
        );
        assert_eq!(resolved.shape, MarkShape::Background);
        assert_eq!(resolved.word, Some("Background"));

        theme::set_theme(ResolvedTheme::Light);
        let light = style(Attention::Background);
        assert_eq!(
            light.mark_color,
            theme::alpha(theme::PALETTE_GREEN(), BACKGROUND_ALPHA_LIGHT)
        );
        assert_eq!(light.shape, MarkShape::Background);
        theme::set_theme(ResolvedTheme::Dark);
    }

    #[test]
    fn done_is_the_only_attention_state_that_uses_accent() {
        for resolved_theme in [ResolvedTheme::Dark, ResolvedTheme::Light] {
            theme::set_theme(resolved_theme);
            let done = style(Attention::Done);
            assert_eq!(done.mark_color, theme::ACCENT());
            assert_eq!(done.word_color, theme::ACCENT());
            assert_eq!(done.shape, MarkShape::Done);
            assert_eq!(done.word, Some("Done"));

            for other in [
                Attention::NeedsYou,
                Attention::Working,
                Attention::Background,
                Attention::Idle,
            ] {
                let s = style(other);
                assert_ne!(s.mark_color, theme::ACCENT(), "{other:?} must not use ACCENT");
                assert_ne!(s.word_color, theme::ACCENT(), "{other:?} word must not use ACCENT");
            }
        }
        theme::set_theme(ResolvedTheme::Dark);
    }

    #[test]
    fn idle_style_uses_fg_dim_hollow_ring_and_no_word() {
        theme::set_theme(ResolvedTheme::Dark);
        let resolved = style(Attention::Idle);
        assert_eq!(resolved.mark_color, theme::FG_DIM());
        assert_eq!(resolved.shape, MarkShape::Idle);
        assert_eq!(resolved.word, None);
    }

    #[test]
    fn all_states_pass_contrast_in_dark_and_light_themes() {
        const MIN_TEXT_CONTRAST: f32 = 4.5;
        const MIN_MARK_CONTRAST: f32 = 3.0;

        for resolved_theme in [ResolvedTheme::Dark, ResolvedTheme::Light] {
            theme::set_theme(resolved_theme);
            let surfaces = [theme::PANEL_BG(), theme::BG_ELEVATED()];
            let ny_surface = needs_you_card_fill(false);

            for state in [
                Attention::NeedsYou,
                Attention::Working,
                Attention::Background,
                Attention::Done,
                Attention::Idle,
            ] {
                let s = style(state);
                for bg in surfaces {
                    let effective_mark = theme::composite_over(bg, s.mark_color);
                    let mark_cr = theme::contrast_ratio(effective_mark, bg);
                    assert!(
                        mark_cr >= MIN_MARK_CONTRAST,
                        "{resolved_theme:?} {state:?} mark contrast {mark_cr:.2} < {MIN_MARK_CONTRAST}"
                    );
                    if s.word.is_some() {
                        let effective_word = theme::composite_over(bg, s.word_color);
                        let word_cr = theme::contrast_ratio(effective_word, bg);
                        assert!(
                            word_cr >= MIN_TEXT_CONTRAST,
                            "{resolved_theme:?} {state:?} word contrast {word_cr:.2} < {MIN_TEXT_CONTRAST}"
                        );
                    }
                }
            }

            // NeedsYou word and mark must also pass on its tinted card surface.
            let ny = style(Attention::NeedsYou);
            assert!(
                theme::contrast_ratio(ny.word_color, ny_surface) >= MIN_TEXT_CONTRAST,
                "{resolved_theme:?} NeedsYou word on tinted card failed 4.5:1"
            );
            assert!(
                theme::contrast_ratio(ny.mark_color, ny_surface) >= MIN_MARK_CONTRAST,
                "{resolved_theme:?} NeedsYou mark on tinted card failed 3:1"
            );

            // Cutout glyphs inside NeedsYou and Done circles must pass >= 4.5:1.
            let cutout = cutout_color();
            assert!(
                theme::contrast_ratio(cutout, style(Attention::NeedsYou).mark_color) >= MIN_TEXT_CONTRAST,
                "{resolved_theme:?} NeedsYou cutout failed"
            );
            assert!(
                theme::contrast_ratio(cutout, style(Attention::Done).mark_color) >= MIN_TEXT_CONTRAST,
                "{resolved_theme:?} Done cutout failed"
            );
        }
        theme::set_theme(ResolvedTheme::Dark);
    }

    #[test]
    fn paint_mark_draws_distinct_shapes_for_each_state() {
        theme::set_theme(ResolvedTheme::Dark);
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);

        for state in [
            Attention::NeedsYou,
            Attention::Working,
            Attention::Background,
            Attention::Done,
            Attention::Idle,
        ] {
            for box_side in [PANEL_MARK_BOX, WORKSPACE_MARK_BOX] {
                let output = ctx
                    .run_ui(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(40.0, 40.0))),
                            ..egui::RawInput::default()
                        },
                        |ui| {
                            paint_mark(ui, egui::pos2(20.0, 20.0), box_side, state);
                        },
                    )
                    .discard_textures();
                assert!(
                    !output.shapes.is_empty(),
                    "expected painted shapes for {state:?} at {box_side}px"
                );
            }
        }
    }

    #[test]
    fn format_count_formats_zero_and_multi_digit_numbers() {
        let mut buf = [0_u8; 20];
        assert_eq!(format_count(0, &mut buf), "0");
        assert_eq!(format_count(1, &mut buf), "1");
        assert_eq!(format_count(42, &mut buf), "42");
        assert_eq!(format_count(12_345, &mut buf), "12345");
    }

    #[test]
    fn working_step_advances_every_500ms_across_eight_positions() {
        assert_eq!(working_step(0.0), 0);
        assert_eq!(working_step(0.499), 0);
        assert_eq!(working_step(0.5), 1);
        assert_eq!(working_step(1.0), 2);
        assert_eq!(working_step(1.5), 3);
        assert_eq!(working_step(2.0), 4);
        assert_eq!(working_step(2.5), 5);
        assert_eq!(working_step(3.0), 6);
        assert_eq!(working_step(3.5), 7);
        assert_eq!(working_step(4.0), 0);
        assert_eq!(working_step(4.5), 1);
        assert_eq!(working_step(f64::NAN), 0);
    }

    #[test]
    fn working_mark_requests_500ms_repaint_only_when_focused_and_animated() {
        use std::time::Duration;

        theme::set_theme(ResolvedTheme::Dark);
        let run = |attention: Attention, focused: bool, animation_time: f32| -> Duration {
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.animation_time = animation_time);
            let frame_input = || egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(40.0, 40.0))),
                focused,
                time: Some(1.25),
                ..egui::RawInput::default()
            };
            let mut repaint_delay = Duration::ZERO;
            for _ in 0..4 {
                let output = ctx
                    .run_ui(frame_input(), |ui| {
                        paint_mark(ui, egui::pos2(20.0, 20.0), PANEL_MARK_BOX, attention);
                    })
                    .discard_textures();
                repaint_delay = output
                    .viewport_output
                    .get(&egui::ViewportId::ROOT)
                    .map_or(Duration::MAX, |viewport| viewport.repaint_delay);
                if !repaint_delay.is_zero() {
                    break;
                }
            }
            repaint_delay
        };

        assert_eq!(run(Attention::Working, true, 0.1), WORKING_STEP_DURATION);
        assert_eq!(run(Attention::Working, false, 0.1), Duration::MAX);
        assert_eq!(run(Attention::Working, true, 0.0), Duration::MAX);
        assert_eq!(run(Attention::Background, true, 0.1), Duration::MAX);
        assert_eq!(run(Attention::NeedsYou, true, 0.1), Duration::MAX);
        assert_eq!(run(Attention::Done, true, 0.1), Duration::MAX);
        assert_eq!(run(Attention::Idle, true, 0.1), Duration::MAX);
    }
}
