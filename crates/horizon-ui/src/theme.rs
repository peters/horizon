#![allow(non_snake_case)]

use std::sync::atomic::{AtomicU8, Ordering};

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color as TerminalColor, NamedColor, Rgb};
use egui::{Color32, CornerRadius, Margin, Shadow, Stroke, Style, Theme, Vec2, Visuals};
use horizon_conversation::LaneState;
use horizon_core::{AppearanceTheme, Attention};

struct ThemePalette {
    bg: Color32,
    bg_elevated: Color32,
    panel_bg: Color32,
    panel_bg_alt: Color32,
    fg: Color32,
    fg_soft: Color32,
    fg_dim: Color32,
    cursor: Color32,
    grid_dot: Color32,
    accent: Color32,
    border_subtle: Color32,
    border_strong: Color32,
    titlebar_bg: Color32,
    toolbar_bg: Color32,
    canvas_sky_top: Color32,
    canvas_sky_mid: Color32,
    canvas_sky_horizon: Color32,
    canvas_ground: Color32,
    canvas_glow_warm: Color32,
    canvas_glow_cool: Color32,
    canvas_horizon_line: Color32,
    btn_close: Color32,
    palette_green: Color32,
    palette_red: Color32,
    palette_yellow: Color32,
    palette_cyan: Color32,
    terminal_palette: [Color32; 16],
}

const DARK_THEME: ThemePalette = ThemePalette {
    bg: Color32::from_rgb(7, 10, 16),
    bg_elevated: Color32::from_rgb(12, 16, 24),
    panel_bg: Color32::from_rgb(16, 20, 30),
    panel_bg_alt: Color32::from_rgb(22, 27, 39),
    fg: Color32::from_rgb(228, 233, 244),
    fg_soft: Color32::from_rgb(174, 185, 205),
    fg_dim: Color32::from_rgb(122, 136, 164),
    cursor: Color32::from_rgb(178, 200, 255),
    grid_dot: Color32::from_rgba_unmultiplied_const(190, 200, 230, 41),
    accent: Color32::from_rgb(106, 144, 255),
    border_subtle: Color32::from_rgb(39, 48, 66),
    border_strong: Color32::from_rgb(68, 84, 112),
    titlebar_bg: Color32::from_rgb(8, 11, 17),
    toolbar_bg: Color32::from_rgb(11, 15, 22),
    canvas_sky_top: Color32::from_rgb(4, 6, 11),
    canvas_sky_mid: Color32::from_rgb(8, 13, 27),
    canvas_sky_horizon: Color32::from_rgb(19, 26, 54),
    canvas_ground: Color32::from_rgb(5, 7, 12),
    canvas_glow_warm: Color32::from_rgba_unmultiplied_const(255, 150, 92, 51),
    canvas_glow_cool: Color32::from_rgba_unmultiplied_const(150, 110, 235, 26),
    canvas_horizon_line: Color32::from_rgba_unmultiplied_const(255, 196, 150, 61),
    btn_close: Color32::from_rgb(235, 96, 88),
    palette_green: Color32::from_rgb(166, 227, 161),
    palette_red: Color32::from_rgb(243, 139, 168),
    palette_yellow: Color32::from_rgb(233, 190, 109),
    palette_cyan: Color32::from_rgb(102, 212, 214),
    terminal_palette: [
        Color32::from_rgb(45, 49, 62),
        Color32::from_rgb(227, 107, 117),
        Color32::from_rgb(143, 213, 130),
        Color32::from_rgb(233, 190, 109),
        Color32::from_rgb(116, 162, 247),
        Color32::from_rgb(202, 151, 234),
        Color32::from_rgb(102, 212, 214),
        Color32::from_rgb(196, 204, 219),
        Color32::from_rgb(74, 80, 97),
        Color32::from_rgb(242, 130, 135),
        Color32::from_rgb(170, 224, 158),
        Color32::from_rgb(244, 207, 133),
        Color32::from_rgb(147, 187, 255),
        Color32::from_rgb(224, 178, 247),
        Color32::from_rgb(141, 225, 227),
        Color32::from_rgb(231, 236, 245),
    ],
};

const LIGHT_THEME: ThemePalette = ThemePalette {
    bg: Color32::from_rgb(243, 240, 234),
    bg_elevated: Color32::from_rgb(250, 248, 243),
    panel_bg: Color32::from_rgb(252, 251, 247),
    panel_bg_alt: Color32::from_rgb(240, 236, 228),
    fg: Color32::from_rgb(26, 30, 38),
    fg_soft: Color32::from_rgb(80, 89, 100),
    fg_dim: Color32::from_rgb(99, 107, 118),
    cursor: Color32::from_rgb(64, 92, 210),
    grid_dot: Color32::from_rgba_unmultiplied_const(120, 105, 80, 56),
    accent: Color32::from_rgb(58, 86, 212),
    border_subtle: Color32::from_rgb(219, 212, 199),
    border_strong: Color32::from_rgb(178, 168, 147),
    titlebar_bg: Color32::from_rgb(246, 243, 236),
    toolbar_bg: Color32::from_rgb(246, 243, 236),
    canvas_sky_top: Color32::from_rgb(247, 245, 240),
    canvas_sky_mid: Color32::from_rgb(243, 239, 232),
    canvas_sky_horizon: Color32::from_rgb(243, 230, 216),
    canvas_ground: Color32::from_rgb(230, 221, 207),
    canvas_glow_warm: Color32::from_rgba_unmultiplied_const(240, 150, 86, 61),
    canvas_glow_cool: Color32::from_rgba_unmultiplied_const(120, 130, 225, 26),
    canvas_horizon_line: Color32::from_rgba_unmultiplied_const(214, 120, 60, 71),
    btn_close: Color32::from_rgb(207, 55, 66),
    palette_green: Color32::from_rgb(18, 134, 84),
    palette_red: Color32::from_rgb(199, 22, 54),
    palette_yellow: Color32::from_rgb(163, 92, 0),
    palette_cyan: Color32::from_rgb(0, 116, 146),
    // Bright variants are the strong versions in light mode: emphasis on paper
    // reads as deeper and more saturated, not as washed-out pastels.
    terminal_palette: [
        Color32::from_rgb(35, 38, 48),
        Color32::from_rgb(210, 15, 57),
        Color32::from_rgb(21, 128, 61),
        Color32::from_rgb(146, 94, 0),
        Color32::from_rgb(27, 96, 232),
        Color32::from_rgb(131, 52, 227),
        Color32::from_rgb(0, 122, 158),
        Color32::from_rgb(55, 60, 78),
        Color32::from_rgb(104, 110, 130),
        Color32::from_rgb(231, 26, 68),
        Color32::from_rgb(13, 111, 53),
        Color32::from_rgb(178, 101, 0),
        Color32::from_rgb(20, 74, 209),
        Color32::from_rgb(152, 42, 232),
        Color32::from_rgb(0, 104, 133),
        Color32::from_rgb(17, 20, 28),
    ],
};

/// Light-mode workspace accents: deep enough to hold contrast when blended
/// into paper-white fills. Indices match `horizon_core::WORKSPACE_COLORS`.
const WORKSPACE_ACCENTS_LIGHT: &[(u8, u8, u8)] = &[
    (49, 108, 235), // blue
    (24, 143, 88),  // green
    (188, 128, 0),  // yellow
    (214, 36, 84),  // red
    (201, 87, 160), // pink
    (0, 146, 168),  // teal
    (139, 88, 226), // mauve
    (219, 111, 40), // peach
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ResolvedTheme {
    Dark,
    Light,
}

impl ResolvedTheme {
    #[must_use]
    const fn as_u8(self) -> u8 {
        match self {
            Self::Dark => 0,
            Self::Light => 1,
        }
    }

    #[must_use]
    const fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Light,
            _ => Self::Dark,
        }
    }

    #[must_use]
    const fn from_egui(theme: Theme) -> Self {
        match theme {
            Theme::Dark => Self::Dark,
            Theme::Light => Self::Light,
        }
    }

    #[must_use]
    const fn to_egui(self) -> Theme {
        match self {
            Self::Dark => Theme::Dark,
            Self::Light => Theme::Light,
        }
    }
}

static CURRENT_THEME: AtomicU8 = AtomicU8::new(ResolvedTheme::Dark.as_u8());

pub fn apply(ctx: &egui::Context, preference: AppearanceTheme) -> ResolvedTheme {
    ctx.set_style_of(Theme::Dark, style_for(ResolvedTheme::Dark));
    ctx.set_style_of(Theme::Light, style_for(ResolvedTheme::Light));

    let resolved = resolve_theme(preference, ctx.system_theme());
    ctx.set_theme(resolved.to_egui());
    set_theme(resolved);
    resolved
}

pub fn set_theme(theme: ResolvedTheme) {
    CURRENT_THEME.store(theme.as_u8(), Ordering::Relaxed);
}

/// The visuals of one theme, for the frame that changes the theme.
///
/// The root ui of a frame takes the style of the theme that was active when the
/// frame began, and every widget of the frame inherits it. A frame that applies
/// another theme gives its own ui these visuals as well, so the fields and the
/// check boxes of that frame are drawn in the theme that the panel around them
/// already has.
#[must_use]
pub fn visuals_of(theme: ResolvedTheme) -> Visuals {
    visuals(theme)
}

#[must_use]
pub fn current_theme() -> ResolvedTheme {
    #[cfg(test)]
    if let Some(theme) = crate::test_egui::theme_override() {
        return theme;
    }
    ResolvedTheme::from_u8(CURRENT_THEME.load(Ordering::Relaxed))
}

#[must_use]
pub fn resolve_theme(preference: AppearanceTheme, system_theme: Option<Theme>) -> ResolvedTheme {
    match preference {
        AppearanceTheme::Auto => system_theme.map_or(ResolvedTheme::Dark, ResolvedTheme::from_egui),
        AppearanceTheme::Dark => ResolvedTheme::Dark,
        AppearanceTheme::Light => ResolvedTheme::Light,
    }
}

#[must_use]
pub fn bg_for(theme: ResolvedTheme) -> Color32 {
    palette_for(theme).bg
}

#[must_use]
pub fn BG() -> Color32 {
    active_palette().bg
}

#[must_use]
pub fn BG_ELEVATED() -> Color32 {
    active_palette().bg_elevated
}

#[must_use]
pub fn PANEL_BG() -> Color32 {
    active_palette().panel_bg
}

#[must_use]
pub fn PANEL_BG_ALT() -> Color32 {
    active_palette().panel_bg_alt
}

#[must_use]
pub fn FG() -> Color32 {
    active_palette().fg
}

#[must_use]
pub fn FG_SOFT() -> Color32 {
    active_palette().fg_soft
}

#[must_use]
pub fn FG_DIM() -> Color32 {
    active_palette().fg_dim
}

#[must_use]
pub fn CURSOR() -> Color32 {
    active_palette().cursor
}

#[must_use]
pub fn GRID_DOT() -> Color32 {
    active_palette().grid_dot
}

#[must_use]
pub fn ACCENT() -> Color32 {
    active_palette().accent
}

#[must_use]
pub fn BORDER_SUBTLE() -> Color32 {
    active_palette().border_subtle
}

#[must_use]
pub fn BORDER_STRONG() -> Color32 {
    active_palette().border_strong
}

#[must_use]
pub fn TITLEBAR_BG() -> Color32 {
    active_palette().titlebar_bg
}

#[must_use]
pub fn CANVAS_SKY_TOP() -> Color32 {
    active_palette().canvas_sky_top
}

#[must_use]
pub fn CANVAS_SKY_MID() -> Color32 {
    active_palette().canvas_sky_mid
}

#[must_use]
pub fn CANVAS_SKY_HORIZON() -> Color32 {
    active_palette().canvas_sky_horizon
}

#[must_use]
pub fn CANVAS_GROUND() -> Color32 {
    active_palette().canvas_ground
}

#[must_use]
pub fn CANVAS_GLOW_WARM() -> Color32 {
    active_palette().canvas_glow_warm
}

#[must_use]
pub fn CANVAS_GLOW_COOL() -> Color32 {
    active_palette().canvas_glow_cool
}

#[must_use]
pub fn CANVAS_HORIZON_LINE() -> Color32 {
    active_palette().canvas_horizon_line
}

#[must_use]
pub fn BTN_CLOSE() -> Color32 {
    active_palette().btn_close
}

#[must_use]
pub fn PALETTE_GREEN() -> Color32 {
    active_palette().palette_green
}

#[must_use]
pub fn PALETTE_RED() -> Color32 {
    active_palette().palette_red
}

#[must_use]
pub fn PALETTE_YELLOW() -> Color32 {
    active_palette().palette_yellow
}

#[must_use]
pub fn PALETTE_CYAN() -> Color32 {
    active_palette().palette_cyan
}

#[must_use]
pub fn blend(base: Color32, tint: Color32, tint_amount: f32) -> Color32 {
    let amount = tint_amount.clamp(0.0, 1.0);
    let keep = 1.0 - amount;

    Color32::from_rgb(
        blend_channel(base.r(), tint.r(), keep, amount),
        blend_channel(base.g(), tint.g(), keep, amount),
        blend_channel(base.b(), tint.b(), keep, amount),
    )
}

#[must_use]
pub fn alpha(color: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

#[must_use]
pub fn composite_over(background: Color32, foreground: Color32) -> Color32 {
    if foreground.a() == 0 {
        return background;
    }
    if foreground.a() == u8::MAX {
        return foreground;
    }

    let [fg_r, fg_g, fg_b, _] = foreground.to_srgba_unmultiplied();
    let amount = f32::from(foreground.a()) / 255.0;
    let keep = 1.0 - amount;

    Color32::from_rgb(
        blend_channel(background.r(), fg_r, keep, amount),
        blend_channel(background.g(), fg_g, keep, amount),
        blend_channel(background.b(), fg_b, keep, amount),
    )
}

#[must_use]
pub fn panel_border(accent: Color32, focused: bool) -> Color32 {
    if focused {
        blend(BORDER_SUBTLE(), accent, 0.52)
    } else {
        BORDER_SUBTLE()
    }
}

#[must_use]
pub fn terminal_color_to_egui(color: TerminalColor, colors: &Colors) -> Color32 {
    match color {
        TerminalColor::Named(name) => colors[name].map_or_else(|| named_color_to_egui(name), rgb_to_egui),
        TerminalColor::Spec(rgb) => rgb_to_egui(rgb),
        TerminalColor::Indexed(index) => palette_color(index, colors),
    }
}

#[must_use]
pub fn ensure_terminal_text_contrast(fg: Color32, bg: Color32) -> Color32 {
    const MIN_CONTRAST_RATIO: f32 = 3.6;

    if contrast_ratio_impl(fg, bg) >= MIN_CONTRAST_RATIO {
        return fg;
    }

    let target = if relative_luminance(bg) < 0.25 {
        Color32::from_rgb(245, 247, 255)
    } else {
        Color32::from_rgb(24, 27, 39)
    };

    for amount in [0.18, 0.32, 0.46, 0.60, 0.74, 0.88, 1.0] {
        let adjusted = blend(fg, target, amount);
        if contrast_ratio_impl(adjusted, bg) >= MIN_CONTRAST_RATIO {
            return adjusted;
        }
    }

    target
}

fn palette_for(theme: ResolvedTheme) -> &'static ThemePalette {
    match theme {
        ResolvedTheme::Dark => &DARK_THEME,
        ResolvedTheme::Light => &LIGHT_THEME,
    }
}

/// Alpha for dark-theme [`Attention::Background`] marks and words.
pub const ATTENTION_BACKGROUND_ALPHA_DARK: u8 = 150;

/// Quiet secondary text color under the active theme: a step under `FG_SOFT`,
/// above `FG_DIM`.
#[must_use]
pub fn secondary_text_color() -> Color32 {
    secondary_text_color_for(current_theme())
}

/// Quiet secondary text color under `theme`: a step under `fg_soft`, above
/// `fg_dim`.
#[must_use]
pub fn secondary_text_color_for(theme: ResolvedTheme) -> Color32 {
    let palette = palette_for(theme);
    let step = match theme {
        ResolvedTheme::Dark => 0.14,
        ResolvedTheme::Light => 0.05,
    };
    blend(palette.fg_soft, palette.bg_elevated, step)
}

/// Contrast-safe word color for an agent [`Attention`] state under the active theme.
#[must_use]
pub fn attention_word_color(attention: Attention) -> Color32 {
    attention_word_color_for(current_theme(), attention)
}

/// Contrast-safe word color for an agent [`Attention`] state under `theme`.
#[must_use]
pub fn attention_word_color_for(theme: ResolvedTheme, attention: Attention) -> Color32 {
    let palette = palette_for(theme);
    let light = theme == ResolvedTheme::Light;
    match attention {
        Attention::NeedsYou => {
            if light {
                blend(palette.palette_yellow, palette.fg, 0.16)
            } else {
                palette.palette_yellow
            }
        }
        Attention::Working => {
            if light {
                blend(palette.palette_green, palette.fg, 0.10)
            } else {
                palette.palette_green
            }
        }
        Attention::Background => {
            if light {
                secondary_text_color_for(theme)
            } else {
                alpha(palette.palette_green, ATTENTION_BACKGROUND_ALPHA_DARK)
            }
        }
        Attention::Done => palette.accent,
        Attention::Idle => secondary_text_color_for(theme),
    }
}

/// Contrast-safe word color for a conversation [`LaneState`] under `theme`.
#[must_use]
pub fn lane_state_word_color_for(theme: ResolvedTheme, state: LaneState) -> Color32 {
    match state {
        LaneState::Working => attention_word_color_for(theme, Attention::Working),
        LaneState::NeedsYou => attention_word_color_for(theme, Attention::NeedsYou),
        LaneState::Done => attention_word_color_for(theme, Attention::Done),
        LaneState::Waits | LaneState::Parked => palette_for(theme).fg_soft,
    }
}

/// Resolved word colors for all five [`LaneState`] values under one theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaneStateWordColors {
    working: Color32,
    needs_you: Color32,
    waits: Color32,
    parked: Color32,
    done: Color32,
}

impl LaneStateWordColors {
    /// Resolve all five lane state word colors for `theme` from
    /// [`lane_state_word_color_for`].
    #[must_use]
    pub fn for_theme(theme: ResolvedTheme) -> Self {
        Self {
            working: lane_state_word_color_for(theme, LaneState::Working),
            needs_you: lane_state_word_color_for(theme, LaneState::NeedsYou),
            waits: lane_state_word_color_for(theme, LaneState::Waits),
            parked: lane_state_word_color_for(theme, LaneState::Parked),
            done: lane_state_word_color_for(theme, LaneState::Done),
        }
    }

    /// Word color for `state` in this resolved theme.
    #[must_use]
    pub const fn color(self, state: LaneState) -> Color32 {
        match state {
            LaneState::Working => self.working,
            LaneState::NeedsYou => self.needs_you,
            LaneState::Waits => self.waits,
            LaneState::Parked => self.parked,
            LaneState::Done => self.done,
        }
    }
}

/// Theme-aware workspace accent for `color_idx` under the active theme.
#[must_use]
pub fn workspace_accent(color_idx: usize) -> Color32 {
    workspace_accent_for(current_theme(), color_idx)
}

/// Theme-aware workspace accent for `color_idx` under `theme`.
#[must_use]
pub fn workspace_accent_for(theme: ResolvedTheme, color_idx: usize) -> Color32 {
    let accents = match theme {
        ResolvedTheme::Dark => horizon_core::WORKSPACE_COLORS,
        ResolvedTheme::Light => WORKSPACE_ACCENTS_LIGHT,
    };
    let (r, g, b) = accents[color_idx % accents.len()];
    Color32::from_rgb(r, g, b)
}

fn active_palette() -> &'static ThemePalette {
    palette_for(current_theme())
}

fn style_for(theme: ResolvedTheme) -> Style {
    let mut style = Style::default();
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.window_margin = Margin::same(0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.visuals = visuals(theme);
    style
}

fn visuals(theme: ResolvedTheme) -> Visuals {
    let palette = palette_for(theme);
    let mut visuals = match theme {
        ResolvedTheme::Dark => Visuals::dark(),
        ResolvedTheme::Light => Visuals::light(),
    };

    let (window_shadow_alpha, popup_shadow_alpha) = match theme {
        ResolvedTheme::Dark => (128, 118),
        ResolvedTheme::Light => (36, 24),
    };

    visuals.window_corner_radius = CornerRadius::same(16);
    visuals.window_shadow = Shadow {
        offset: [0, 10],
        blur: 28,
        spread: 2,
        color: Color32::from_black_alpha(window_shadow_alpha),
    };
    visuals.window_stroke = Stroke::new(1.0_f32, palette.border_subtle);
    visuals.window_fill = palette.panel_bg;
    visuals.window_highlight_topmost = false;

    visuals.panel_fill = palette.toolbar_bg;
    visuals.faint_bg_color = palette.panel_bg_alt;
    visuals.extreme_bg_color = palette.bg;
    visuals.code.bg_color = palette.bg_elevated;
    visuals.override_text_color = Some(palette.fg);
    visuals.hyperlink_color = palette.accent;
    visuals.resize_corner_size = 15.0;

    visuals.widgets.noninteractive.bg_fill = palette.bg_elevated;
    visuals.widgets.noninteractive.weak_bg_fill = palette.panel_bg_alt;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, palette.fg_dim);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(12);

    visuals.widgets.inactive.bg_fill = palette.panel_bg_alt;
    visuals.widgets.inactive.weak_bg_fill = palette.bg_elevated;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, palette.fg_soft);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(12);

    visuals.widgets.hovered.bg_fill = blend(palette.panel_bg_alt, palette.accent, 0.16);
    visuals.widgets.hovered.weak_bg_fill = palette.bg_elevated;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, palette.fg);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(12);

    visuals.widgets.active.bg_fill = blend(palette.panel_bg_alt, palette.accent, 0.22);
    visuals.widgets.active.weak_bg_fill = palette.bg_elevated;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, palette.fg);
    visuals.widgets.active.corner_radius = CornerRadius::same(12);

    visuals.selection.bg_fill = alpha(palette.accent, 54);
    visuals.selection.stroke = Stroke::new(1.0_f32, palette.accent);
    visuals.popup_shadow = Shadow {
        offset: [0, 6],
        blur: 22,
        spread: 0,
        color: Color32::from_black_alpha(popup_shadow_alpha),
    };

    visuals
}

fn blend_channel(base: u8, tint: u8, keep: f32, amount: f32) -> u8 {
    let mixed = ((f32::from(base) * keep) + (f32::from(tint) * amount))
        .round()
        .clamp(0.0, 255.0);

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        mixed as u8
    }
}

fn named_color_to_egui(color: NamedColor) -> Color32 {
    let palette = active_palette();

    match color {
        NamedColor::Black => palette.terminal_palette[0],
        NamedColor::Red => palette.terminal_palette[1],
        NamedColor::Green => palette.terminal_palette[2],
        NamedColor::Yellow => palette.terminal_palette[3],
        NamedColor::Blue => palette.terminal_palette[4],
        NamedColor::Magenta => palette.terminal_palette[5],
        NamedColor::Cyan => palette.terminal_palette[6],
        NamedColor::White => palette.terminal_palette[7],
        NamedColor::BrightBlack => palette.terminal_palette[8],
        NamedColor::BrightRed => palette.terminal_palette[9],
        NamedColor::BrightGreen => palette.terminal_palette[10],
        NamedColor::BrightYellow => palette.terminal_palette[11],
        NamedColor::BrightBlue => palette.terminal_palette[12],
        NamedColor::BrightMagenta => palette.terminal_palette[13],
        NamedColor::BrightCyan => palette.terminal_palette[14],
        NamedColor::BrightWhite => palette.terminal_palette[15],
        NamedColor::Foreground | NamedColor::BrightForeground => palette.fg,
        NamedColor::Background => palette.panel_bg,
        NamedColor::Cursor => palette.cursor,
        NamedColor::DimForeground => alpha(palette.fg_soft, 196),
        NamedColor::DimBlack => alpha(palette.terminal_palette[0], 196),
        NamedColor::DimRed => alpha(palette.terminal_palette[1], 196),
        NamedColor::DimGreen => alpha(palette.terminal_palette[2], 196),
        NamedColor::DimYellow => alpha(palette.terminal_palette[3], 196),
        NamedColor::DimBlue => alpha(palette.terminal_palette[4], 196),
        NamedColor::DimMagenta => alpha(palette.terminal_palette[5], 196),
        NamedColor::DimCyan => alpha(palette.terminal_palette[6], 196),
        NamedColor::DimWhite => alpha(palette.terminal_palette[7], 196),
    }
}

fn palette_color(index: u8, colors: &Colors) -> Color32 {
    let palette = active_palette();
    let index = usize::from(index);
    if index < palette.terminal_palette.len() {
        colors[index].map_or(palette.terminal_palette[index], rgb_to_egui)
    } else if let Some(rgb) = colors[index] {
        rgb_to_egui(rgb)
    } else if index < 232 {
        let idx = index - 16;
        let steps = [0_u8, 95, 135, 175, 215, 255];
        Color32::from_rgb(steps[idx / 36], steps[(idx % 36) / 6], steps[idx % 6])
    } else {
        let value = 8 + ((index - 232) * 10);
        let value = u8::try_from(value).unwrap_or(u8::MAX);
        Color32::from_rgb(value, value, value)
    }
}

fn rgb_to_egui(rgb: Rgb) -> Color32 {
    Color32::from_rgb(rgb.r, rgb.g, rgb.b)
}

fn relative_luminance(color: Color32) -> f32 {
    fn linear(channel: u8) -> f32 {
        let srgb = f32::from(channel) / 255.0;
        if srgb <= 0.04045 {
            srgb / 12.92
        } else {
            ((srgb + 0.055) / 1.055).powf(2.4)
        }
    }

    0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
}

#[must_use]
pub(crate) fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    contrast_ratio_impl(a, b)
}

fn contrast_ratio_impl(a: Color32, b: Color32) -> f32 {
    let a = relative_luminance(a);
    let b = relative_luminance(b);
    let (lighter, darker) = if a >= b { (a, b) } else { (b, a) };
    (lighter + 0.05) / (darker + 0.05)
}

#[cfg(test)]
mod tests {
    use super::{
        ATTENTION_BACKGROUND_ALPHA_DARK, LaneStateWordColors, ResolvedTheme, alpha, attention_word_color_for, bg_for,
        composite_over, contrast_ratio, ensure_terminal_text_contrast, lane_state_word_color_for, palette_for,
        resolve_theme, secondary_text_color_for, workspace_accent_for,
    };
    use egui::{Color32, Theme};
    use horizon_conversation::LaneState;
    use horizon_core::{AppearanceTheme, Attention};

    #[test]
    fn alpha_preserves_unmultiplied_color_channels() {
        assert_eq!(
            alpha(Color32::from_rgb(116, 162, 247), 40),
            Color32::from_rgba_unmultiplied(116, 162, 247, 40),
        );
    }

    #[test]
    fn light_and_dark_backgrounds_differ() {
        assert_ne!(bg_for(ResolvedTheme::Dark), bg_for(ResolvedTheme::Light));
    }

    #[test]
    fn light_terminal_palette_keeps_contrast_on_panel_background() {
        // Matches the >= 4.2:1 contrast promised for the light terminal palette;
        // this is stricter than the render-time floor in ensure_terminal_text_contrast.
        const MIN_LIGHT_PALETTE_CONTRAST: f32 = 4.2;

        let panel_bg = palette_for(ResolvedTheme::Light).panel_bg;
        for color in palette_for(ResolvedTheme::Light).terminal_palette {
            assert!(
                contrast_ratio(color, panel_bg) >= MIN_LIGHT_PALETTE_CONTRAST,
                "terminal color {color:?} is too close to the light panel background",
            );
        }
    }

    #[test]
    fn every_text_color_is_readable_on_every_surface() {
        const MIN_TEXT_CONTRAST: f32 = 4.5;

        for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
            let palette = palette_for(resolved);
            for surface in [
                palette.bg,
                palette.bg_elevated,
                palette.panel_bg,
                palette.panel_bg_alt,
                palette.titlebar_bg,
                palette.toolbar_bg,
            ] {
                let steps = [
                    palette.fg,
                    palette.fg_soft,
                    secondary_text_color_for(resolved),
                    palette.fg_dim,
                ]
                .map(|color| contrast_ratio(color, surface));
                assert!(
                    steps[3] >= MIN_TEXT_CONTRAST,
                    "{resolved:?}: the dim text has a contrast of {} on {surface:?}",
                    steps[3],
                );
                assert!(
                    steps.is_sorted_by(|stronger, weaker| stronger > weaker),
                    "{resolved:?}: the text colors on {surface:?} are not in order: {steps:?}",
                );
            }
        }
    }

    #[test]
    fn workspace_accent_varies_by_theme() {
        for idx in 0..horizon_core::WORKSPACE_COLORS.len() {
            assert_ne!(
                workspace_accent_for(ResolvedTheme::Dark, idx),
                workspace_accent_for(ResolvedTheme::Light, idx),
                "workspace accent {idx} should have distinct dark and light variants",
            );
        }
    }

    #[test]
    fn auto_theme_prefers_system_theme() {
        assert_eq!(
            resolve_theme(AppearanceTheme::Auto, Some(Theme::Light)),
            ResolvedTheme::Light
        );
        assert_eq!(
            resolve_theme(AppearanceTheme::Auto, Some(Theme::Dark)),
            ResolvedTheme::Dark
        );
    }

    #[test]
    fn auto_theme_falls_back_to_dark_without_system_preference() {
        assert_eq!(resolve_theme(AppearanceTheme::Auto, None), ResolvedTheme::Dark);
    }

    #[test]
    fn ensure_terminal_text_contrast_lifts_low_contrast_pairs() {
        let bg = Color32::from_rgb(92, 95, 119);
        let fg = Color32::from_rgb(124, 127, 147);

        let adjusted = ensure_terminal_text_contrast(fg, bg);

        assert!(contrast_ratio(adjusted, bg) >= 3.6);
    }

    #[test]
    fn composite_over_flattens_translucent_text_against_background() {
        let bg = Color32::from_rgb(230, 234, 242);
        let fg = alpha(Color32::from_rgb(92, 95, 119), 196);

        assert_eq!(composite_over(bg, fg), Color32::from_rgb(124, 127, 147));
    }

    #[test]
    fn attention_word_colors_share_dark_background_alpha_and_secondary_text() {
        assert_eq!(
            attention_word_color_for(ResolvedTheme::Dark, Attention::Background),
            alpha(
                palette_for(ResolvedTheme::Dark).palette_green,
                ATTENTION_BACKGROUND_ALPHA_DARK
            )
        );
        assert_eq!(
            attention_word_color_for(ResolvedTheme::Light, Attention::Background),
            secondary_text_color_for(ResolvedTheme::Light)
        );
        for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
            assert_eq!(
                attention_word_color_for(resolved, Attention::Idle),
                secondary_text_color_for(resolved)
            );
        }
    }

    #[test]
    fn lane_state_word_colors_match_attention_table_and_soft_foreground() {
        for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
            let resolved_table = LaneStateWordColors::for_theme(resolved);
            let expected = [
                (
                    LaneState::Working,
                    attention_word_color_for(resolved, Attention::Working),
                ),
                (
                    LaneState::NeedsYou,
                    attention_word_color_for(resolved, Attention::NeedsYou),
                ),
                (LaneState::Waits, palette_for(resolved).fg_soft),
                (LaneState::Parked, palette_for(resolved).fg_soft),
                (LaneState::Done, attention_word_color_for(resolved, Attention::Done)),
            ];
            for (state, color) in expected {
                assert_eq!(lane_state_word_color_for(resolved, state), color);
                assert_eq!(resolved_table.color(state), color);
            }
        }
    }
}
