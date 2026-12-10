//! Visual tokens, typography metrics, and color recipes for the conversation view.
//!
//! Every size, radius, spacing, and blend value lives here so block renderers
//! stay consistent across dark and light themes and scale cleanly with canvas zoom.

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color as TerminalColor, NamedColor};
use egui::{Color32, CornerRadius, FontId, Margin, Stroke};
use horizon_conversation::TokenClass;

use crate::theme::{self, ResolvedTheme};

/// Maximum width of the centered reading column at 100 % zoom (logical points).
pub const MAX_COLUMN_WIDTH: f32 = 720.0;

/// Minimum allowed zoom factor for conversation rendering.
pub const MIN_ZOOM: f32 = 0.25;

/// Maximum allowed zoom factor for conversation rendering.
pub const MAX_ZOOM: f32 = 4.0;

/// Maximum nesting depth rendered for recursive quotes and lists.
pub const MAX_RENDER_DEPTH: usize = 32;

/// Maximum number of table columns rendered defensively if a document was not
/// pre-validated through `ConversationDocumentBuilder`.
pub const MAX_RENDER_TABLE_COLUMNS: usize = 512;

/// Maximum pixel height reserved for an image embed placeholder.
const MAX_EMBED_IMAGE_HEIGHT: f32 = 420.0;

/// Default height for an image embed whose intrinsic dimensions are unknown.
const DEFAULT_EMBED_IMAGE_HEIGHT: f32 = 160.0;

/// Layout geometry derived from a view width and text scale factor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextLayout {
    /// Body text size in points.
    pub body_size: f32,
    /// `body_size / 14.0`: the factor of the `N * metrics.zoom` literals.
    pub zoom: f32,
    /// Horizontal scroll padding on each side.
    pub side_pad: f32,
    /// Reading column width in a wide view.
    pub max_column_width: f32,
    /// Reading column width in this view.
    pub column_width: f32,
}

/// Compute the body size and reading column geometry for `view_width` and `text_factor`.
#[must_use]
pub fn text_layout(view_width: f32, text_factor: f32) -> TextLayout {
    let zoom = clamp_zoom(text_factor);
    let body_size = 14.0 * zoom;
    let side_pad = 20.0 * zoom;
    let max_column_width = MAX_COLUMN_WIDTH * zoom;
    let finite_width = if view_width.is_finite() { view_width } else { 0.0 };
    let column_width = (finite_width - 2.0 * side_pad).max(80.0).min(max_column_width);
    TextLayout {
        body_size,
        zoom,
        side_pad,
        max_column_width,
        column_width,
    }
}

/// Zoom-scaled metrics and resolved colors for one frame of conversation rendering.
#[derive(Clone, Copy, Debug)]
pub struct ConversationMetrics {
    pub zoom: f32,
    pub picture_scale: f32,
    pub theme: ResolvedTheme,
    pub max_column_width: f32,
    pub column_width: f32,
    pub scroll_pad_top: f32,
    pub scroll_pad_x: f32,
    pub scroll_pad_bottom: f32,
    pub block_gap: f32,
    pub node_gap: f32,
    pub body_size: f32,
    pub body_line_height: f32,
    pub person_line_height: f32,
    pub person_max_width_ratio: f32,
    pub bubble_radius: u8,
    pub bubble_pad_x: i8,
    pub bubble_pad_y: i8,
    pub block_radius: u8,
    pub card_radius: u8,
    pub chip_radius: u8,
    pub code_size: f32,
    pub code_line_height: f32,
    pub code_header_height: f32,
    pub inline_code_size: f32,
    pub table_text_size: f32,
    pub table_cell_pad_x: f32,
    pub table_cell_pad_y: f32,
    pub list_indent: f32,
    pub list_item_gap: f32,
    pub task_checkbox_size: f32,
    pub task_gap: f32,
    pub quote_bar_width: f32,
    pub quote_pad_left: f32,
    pub tool_summary_height: f32,
    pub tool_row_min_height: f32,
    pub question_option_min_height: f32,
    pub status_height: f32,
    pub status_pad_x: f32,
    pub overscan: f32,
    pub tail_threshold: f32,
}

impl ConversationMetrics {
    /// Construct view-scaled metrics for `view_width`, `text_factor`, and the active theme.
    #[must_use]
    pub fn for_view(view_width: f32, text_factor: f32, resolved_theme: ResolvedTheme) -> Self {
        let picture_scale = clamp_zoom(text_factor);
        let layout = text_layout(view_width, picture_scale);
        let z = layout.zoom;
        let body_size = layout.body_size;
        Self {
            zoom: z,
            picture_scale,
            theme: resolved_theme,
            max_column_width: layout.max_column_width,
            column_width: layout.column_width,
            scroll_pad_top: 18.0 * z,
            scroll_pad_x: layout.side_pad,
            scroll_pad_bottom: 10.0 * z,
            block_gap: 14.0 * z,
            node_gap: 10.0 * z,
            body_size,
            body_line_height: body_size * 1.6,
            person_line_height: body_size * 1.5,
            person_max_width_ratio: 0.85,
            bubble_radius: scale_u8(12.0, z),
            bubble_pad_x: scale_i8(14.0, z),
            bubble_pad_y: scale_i8(10.0, z),
            block_radius: scale_u8(10.0, z),
            card_radius: scale_u8(12.0, z),
            chip_radius: scale_u8(8.0, z),
            code_size: 12.5 * z,
            code_line_height: 12.5 * 1.5 * z,
            code_header_height: 28.0 * z,
            inline_code_size: body_size * 0.88,
            table_text_size: 13.0 * z,
            table_cell_pad_x: 12.0 * z,
            table_cell_pad_y: 7.0 * z,
            list_indent: 22.0 * z,
            list_item_gap: 4.0 * z,
            task_checkbox_size: 15.0 * z,
            task_gap: 9.0 * z,
            quote_bar_width: (3.0 * z).max(1.5),
            quote_pad_left: 12.0 * z,
            tool_summary_height: 30.0 * z,
            tool_row_min_height: 32.0 * z,
            question_option_min_height: 32.0 * z,
            status_height: 28.0 * z,
            status_pad_x: 20.0 * z,
            overscan: 120.0 * z,
            tail_threshold: 16.0 * z,
        }
    }

    #[must_use]
    pub fn body_font(&self) -> FontId {
        FontId::proportional(self.body_size)
    }

    #[must_use]
    pub fn inline_code_font(&self) -> FontId {
        FontId::monospace(self.inline_code_size)
    }

    #[must_use]
    pub fn code_font(&self) -> FontId {
        FontId::monospace(self.code_size)
    }

    #[must_use]
    pub fn table_font(&self) -> FontId {
        FontId::proportional(self.table_text_size)
    }

    #[must_use]
    pub fn heading_font(&self, level: u8) -> FontId {
        let base = match level {
            1 => 20.0,
            2 => 18.0,
            3 => 16.0,
            4 => 15.0,
            5 => 14.0,
            _ => 13.5,
        };
        FontId::proportional(base * self.zoom)
    }

    #[must_use]
    pub fn heading_color(level: u8) -> Color32 {
        if level >= 6 { theme::FG_SOFT() } else { theme::FG() }
    }

    #[must_use]
    pub fn person_bubble_fill() -> Color32 {
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.10)
    }

    #[must_use]
    pub fn person_bubble_margin(&self) -> Margin {
        Margin::symmetric(self.bubble_pad_x, self.bubble_pad_y)
    }

    #[must_use]
    pub fn bubble_corner_radius(&self) -> CornerRadius {
        CornerRadius::same(self.bubble_radius)
    }

    #[must_use]
    pub fn block_corner_radius(&self) -> CornerRadius {
        CornerRadius::same(self.block_radius)
    }

    #[must_use]
    pub fn card_corner_radius(&self) -> CornerRadius {
        CornerRadius::same(self.card_radius)
    }

    #[must_use]
    pub fn chip_corner_radius(&self) -> CornerRadius {
        CornerRadius::same(self.chip_radius)
    }

    #[must_use]
    pub fn quote_bar_color() -> Color32 {
        theme::alpha(theme::ACCENT(), 128)
    }

    #[must_use]
    pub fn question_option_selected_fill() -> Color32 {
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.14)
    }

    #[must_use]
    pub fn jump_button_fill() -> Color32 {
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.20)
    }

    #[must_use]
    pub fn jump_button_border() -> Stroke {
        Stroke::new(1.0, theme::blend(theme::BORDER_SUBTLE(), theme::ACCENT(), 0.55))
    }

    /// Compute `(box_height, fitted_image_size)` for an image embed inside `max_width`.
    ///
    /// Preserves exact aspect ratio, never upscales beyond 1:1 logical pixels, caps
    /// height at `MAX_EMBED_IMAGE_HEIGHT * picture_scale`, and returns identical
    /// `box_height` before and after pixels arrive when dimensions are known.
    #[must_use]
    pub fn embed_image_box_size(&self, width: u32, height: u32, max_width: f32) -> (f32, egui::Vec2) {
        let max_h = MAX_EMBED_IMAGE_HEIGHT * self.picture_scale;
        let min_h = 64.0 * self.picture_scale;
        if width > 0 && height > 0 && max_width > 1.0 {
            let w = f64::from(width);
            let h = f64::from(height);
            let scale = (f64::from(max_width) / w).min(f64::from(max_h) / h).min(1.0);
            #[allow(clippy::cast_possible_truncation)]
            let img_w = (w * scale).max(1.0) as f32;
            #[allow(clippy::cast_possible_truncation)]
            let img_h = (h * scale).max(1.0) as f32;
            let box_h = img_h.clamp(min_h, max_h);
            (box_h, egui::Vec2::new(img_w, img_h))
        } else {
            let h = DEFAULT_EMBED_IMAGE_HEIGHT * self.picture_scale;
            (h, egui::Vec2::new(max_width.max(1.0), h))
        }
    }

    #[must_use]
    pub fn embed_placeholder_height(&self, width: u32, height: u32, max_width: f32) -> f32 {
        self.embed_image_box_size(width, height, max_width).0
    }

    /// Map a [`TokenClass`] to the active theme's terminal syntax palette color.
    #[must_use]
    pub fn token_color(class: TokenClass, resolved_theme: ResolvedTheme) -> Color32 {
        let colors = Colors::default();
        match class {
            TokenClass::Keyword => theme::terminal_color_to_egui(TerminalColor::Named(NamedColor::Magenta), &colors),
            TokenClass::String | TokenClass::Added => {
                theme::terminal_color_to_egui(TerminalColor::Named(NamedColor::Green), &colors)
            }
            TokenClass::Number => theme::terminal_color_to_egui(TerminalColor::Named(NamedColor::Yellow), &colors),
            TokenClass::Type | TokenClass::Hunk => {
                theme::terminal_color_to_egui(TerminalColor::Named(NamedColor::Cyan), &colors)
            }
            TokenClass::Function => theme::terminal_color_to_egui(TerminalColor::Named(NamedColor::Blue), &colors),
            TokenClass::Comment => match resolved_theme {
                ResolvedTheme::Dark => theme::FG_DIM(),
                ResolvedTheme::Light => {
                    theme::terminal_color_to_egui(TerminalColor::Named(NamedColor::BrightBlack), &colors)
                }
            },
            TokenClass::Punctuation => theme::FG_SOFT(),
            TokenClass::Removed => theme::terminal_color_to_egui(TerminalColor::Named(NamedColor::Red), &colors),
        }
    }
}

/// Small readable labels. Passes 4.5:1 on `PANEL_BG`, `BG_ELEVATED`, and `PANEL_BG_ALT` in both themes.
#[must_use]
pub fn muted_text(resolved_theme: ResolvedTheme) -> Color32 {
    let t = match resolved_theme {
        ResolvedTheme::Dark => 0.40,
        ResolvedTheme::Light => 0.66,
    };
    theme::blend(theme::FG_DIM(), theme::FG_SOFT(), t)
}

/// Clamp `zoom` to a finite, supported range.
#[must_use]
pub fn clamp_zoom(zoom: f32) -> f32 {
    if zoom.is_finite() {
        zoom.clamp(MIN_ZOOM, MAX_ZOOM)
    } else {
        1.0
    }
}

#[must_use]
pub fn scale_u8(base: f32, zoom: f32) -> u8 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        (base * zoom).round().clamp(1.0, f32::from(u8::MAX)) as u8
    }
}

#[must_use]
pub fn scale_i8(base: f32, zoom: f32) -> i8 {
    #[allow(clippy::cast_possible_truncation)]
    {
        (base * zoom).round().clamp(1.0, f32::from(i8::MAX)) as i8
    }
}

#[cfg(test)]
mod tests {
    use super::{ConversationMetrics, MAX_COLUMN_WIDTH, muted_text, text_layout};
    use crate::test_egui::with_theme;
    use crate::theme::{self, ResolvedTheme};

    #[test]
    fn text_layout_matches_current_column_and_handles_non_finite_width() {
        let narrow = text_layout(476.0, 1.0);
        assert_eq!(narrow.body_size, 14.0);
        assert_eq!(narrow.zoom, 1.0);
        assert_eq!(narrow.side_pad, 20.0);
        assert_eq!(narrow.max_column_width, MAX_COLUMN_WIDTH);
        assert_eq!(narrow.column_width, 436.0);

        let medium = text_layout(700.0, 1.0);
        assert_eq!(medium.column_width, 660.0);

        let wide = text_layout(1280.0, 1.0);
        assert_eq!(wide.column_width, MAX_COLUMN_WIDTH);

        let tiny = text_layout(60.0, 1.0);
        assert_eq!(tiny.column_width, 80.0);

        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let layout = text_layout(bad, 1.0);
            assert_eq!(layout.column_width, 80.0);
        }
    }

    #[test]
    fn for_view_populates_column_width_and_picture_scale() {
        let m = ConversationMetrics::for_view(476.0, 1.0, ResolvedTheme::Dark);
        assert_eq!(m.column_width, 436.0);
        assert_eq!(m.max_column_width, 720.0);
        assert_eq!(m.scroll_pad_x, 20.0);
        assert_eq!(m.picture_scale, 1.0);
        assert_eq!(m.zoom, 1.0);

        // embed_image_box_size scales by picture_scale, not zoom.
        let mut diverged = m;
        diverged.zoom = 2.0;
        diverged.picture_scale = 1.0;
        assert_eq!(
            diverged.embed_image_box_size(2000, 1000, 720.0),
            m.embed_image_box_size(2000, 1000, 720.0)
        );
        assert_eq!(
            diverged.embed_image_box_size(0, 0, 720.0),
            m.embed_image_box_size(0, 0, 720.0)
        );
    }

    #[test]
    fn muted_text_meets_wcag_aa_contrast_on_all_surfaces_in_both_themes() {
        for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
            let _guard = with_theme(resolved);
            let fg = muted_text(resolved);
            let surfaces = [
                ("PANEL_BG", theme::PANEL_BG()),
                ("BG_ELEVATED", theme::BG_ELEVATED()),
                ("PANEL_BG_ALT", theme::PANEL_BG_ALT()),
            ];
            for (name, bg) in surfaces {
                let ratio = theme::contrast_ratio(fg, bg);
                assert!(
                    ratio >= 4.5,
                    "muted_text ({fg:?}) on {name} ({bg:?}) in {resolved:?} has contrast {ratio:.2}:1 (< 4.5:1)"
                );
            }
        }
    }
}
