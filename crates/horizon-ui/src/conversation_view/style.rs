//! Visual tokens, typography metrics, and color recipes for the conversation view.
//!
//! Every size, radius, spacing, and blend value lives here so block renderers
//! stay consistent across dark and light themes and scale cleanly with canvas zoom.

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color as TerminalColor, NamedColor};
use egui::emath::GuiRounding;
use egui::{Color32, CornerRadius, FontId, Margin, Stroke};
use horizon_conversation::TokenClass;

use crate::theme::{self, ResolvedTheme};

/// Baseline measure for the automatic text size of a view up to
/// [`AUTO_BODY_GROWTH_START`].
pub const COLUMN_EM: f32 = 40.0;

/// Width of the open turn outline, in em of the body size.
pub const OUTLINE_EM: f32 = 14.5;

/// Space between the open turn outline and the reading column, in em of the body size.
pub const OUTLINE_GAP_EM: f32 = 3.0;

/// View width at which space for the turn outline starts to open, in em of the
/// body size. The reading column of a narrower view fills the view.
pub const OUTLINE_START_EM: f32 = 72.0;

/// Space left of the reading column at which the outline has room for readable
/// rows, in em of the body size. The outline is hidden in a smaller space.
const OUTLINE_SHOW_EM: f32 = 9.0;

/// Widest message of the person, in em of the body size. A longer message
/// wraps, so that it stays a bubble at the right edge of a wide column.
pub const PERSON_MAX_EM: f32 = 64.0;

/// Mean width of a character of prose in the UI face, in em of the body size,
/// with the loss at the end of a wrapped line; a 40 em column holds about 83 characters.
pub const PROSE_CHAR_EM: f32 = 0.48;

/// Horizontal scroll padding on each side, in em of the body size.
pub const SIDE_PAD_EM: f32 = 1.5;

/// Minimum automatic body text size in points.
pub const AUTO_BODY_MIN: f32 = 15.0;

/// Automatic body text size in points of a view of usual width.
const AUTO_BODY_REGULAR: f32 = 18.0;

/// Maximum automatic body text size in points, for a very wide view.
pub const AUTO_BODY_MAX: f32 = 22.0;

/// View width at 100 % text at which the automatic size grows above
/// [`AUTO_BODY_REGULAR`]. The outline is fully open below this width.
const AUTO_BODY_GROWTH_START: f32 = 1800.0;

/// Additional view width for one more point of text above the start of the growth.
const AUTO_BODY_GROWTH_WIDTH: f32 = 550.0;

/// Body size that the `N * metrics.zoom` literals were drawn for.
pub const DESIGN_BODY: f32 = 14.0;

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
    /// Reading column width in this view.
    pub column_width: f32,
}

/// The body size for a view `view_width` points wide, before the text size of the panel.
#[must_use]
pub fn auto_body_size(view_width: f32) -> f32 {
    if !view_width.is_finite() {
        return AUTO_BODY_MIN;
    }
    (view_width / (COLUMN_EM + 2.0 * SIDE_PAD_EM))
        .floor()
        .clamp(AUTO_BODY_MIN, AUTO_BODY_REGULAR)
}

/// Points of text to add to [`auto_body_size`] in a very wide view. Larger text
/// needs more width before it grows, so the text size and the space for the
/// outline never change at the same width.
fn wide_body_growth(view_width: f32, factor: f32) -> f32 {
    if !view_width.is_finite() {
        return 0.0;
    }
    ((view_width / factor.max(1.0) - AUTO_BODY_GROWTH_START) / AUTO_BODY_GROWTH_WIDTH)
        .clamp(0.0, AUTO_BODY_MAX - AUTO_BODY_REGULAR)
}

/// Compute the body size and reading column geometry for `view_width` and `text_factor`.
#[must_use]
pub fn text_layout(view_width: f32, text_factor: f32) -> TextLayout {
    let factor = clamp_zoom(text_factor);
    let auto_size = auto_body_size(view_width) + wide_body_growth(view_width, factor);
    let body_size = (auto_size * factor * 2.0).round() / 2.0;
    let side_pad = SIDE_PAD_EM * body_size;
    let finite_width = if view_width.is_finite() { view_width } else { 0.0 };
    let column_width = finite_width - 2.0 * side_pad - outline_opening(finite_width, body_size);
    TextLayout {
        body_size,
        zoom: body_size / DESIGN_BODY,
        side_pad,
        column_width: column_width.max(80.0),
    }
}

/// Width taken from the reading column for the turn outline. It takes each
/// point of additional view width until the outline is open, so the column
/// keeps its width there and the text does not wrap again.
fn outline_opening(view_width: f32, body_size: f32) -> f32 {
    (view_width - OUTLINE_START_EM * body_size).clamp(0.0, (OUTLINE_EM + OUTLINE_GAP_EM) * body_size)
}

/// Horizontal geometry of a conversation view with space for the turn outline
/// (at least [`OUTLINE_START_EM`] wide).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WideLayout {
    /// Distance from the left edge of the view to the outline's left edge.
    pub outline_left: f32,
    /// Width of the outline, or `0.0` while its space is too small for rows.
    pub outline_width: f32,
    /// Distance from the left edge of the view to the reading column's left edge.
    pub column_left: f32,
    /// Width shared by the transcript, the composer and the status line.
    pub column_width: f32,
}

/// Compute the wide-mode geometry for `view_width` and `layout`, or `None` below
/// [`OUTLINE_START_EM`].
#[must_use]
pub fn wide_layout(view_width: f32, layout: &TextLayout) -> Option<WideLayout> {
    let body_size = layout.body_size;
    if !view_width.is_finite() || view_width < OUTLINE_START_EM * body_size {
        return None;
    }
    let opening = outline_opening(view_width, body_size);
    let show_at = OUTLINE_SHOW_EM * body_size;
    // Half of a small opening stays at the right, so the margins are equal
    // until the outline has room. The right half is zero when it shows.
    let trailing = (opening * 0.5).min(show_at - opening).max(0.0);
    let gutter = opening - trailing;
    let outline_width = if gutter >= show_at {
        gutter * OUTLINE_EM / (OUTLINE_EM + OUTLINE_GAP_EM)
    } else {
        0.0
    };
    Some(WideLayout {
        outline_left: layout.side_pad,
        outline_width,
        column_left: layout.side_pad + gutter,
        column_width: layout.column_width,
    })
}

/// Left offset (from the view's left edge) and width of the reading column for
/// `view_width` and `layout`.
#[must_use]
pub fn column_bounds(view_width: f32, layout: &TextLayout) -> (f32, f32) {
    if let Some(wide) = wide_layout(view_width, layout) {
        (wide.column_left, wide.column_width)
    } else {
        let finite_w = if view_width.is_finite() { view_width } else { 0.0 };
        let full_w = finite_w.max(layout.column_width);
        let side_margin = ((full_w - layout.column_width) * 0.5).max(layout.side_pad);
        (side_margin, layout.column_width)
    }
}

/// Screen position of a conversation view and the display scale. With these the
/// outline and the reading column start on whole physical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewPlacement {
    /// Left edge of the view in logical points.
    pub left: f32,
    /// Physical pixels in one logical point.
    pub pixels_per_point: f32,
}

impl ViewPlacement {
    /// Placement of a view that paints in `view_rect` on the display of `ctx`.
    #[must_use]
    pub fn of(ctx: &egui::Context, view_rect: egui::Rect) -> Self {
        Self {
            left: view_rect.min.x,
            pixels_per_point: ctx.pixels_per_point(),
        }
    }

    /// Move `offset` (from the left edge of the view) by less than one physical
    /// pixel, so that `left + offset` is on a whole physical pixel.
    fn snap_offset(self, offset: f32) -> f32 {
        let scale = self.pixels_per_point;
        if !(scale.is_finite() && scale > 0.0 && self.left.is_finite()) {
            return offset;
        }
        ((self.left + offset) * scale).round() / scale - self.left
    }

    fn same_as(self, other: Self) -> bool {
        self.left.to_bits() == other.left.to_bits()
            && self.pixels_per_point.to_bits() == other.pixels_per_point.to_bits()
    }
}

/// Height of the band above the first message that holds its static label, before zoom.
const TOP_LABEL_BAND: f32 = 18.0;
/// Free space between that band and the first message, before zoom.
const TOP_LABEL_GAP: f32 = 10.0;

/// Horizontal geometry of one conversation view. The transcript, its chrome and
/// the composer read the reading column from this one value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewColumns {
    view_width: f32,
    text_factor: f32,
    placement: Option<ViewPlacement>,
    outline: bool,
    /// Body size and column width for the view width and text size.
    pub layout: TextLayout,
    /// Outline and column positions when the view has space for the outline.
    pub wide: Option<WideLayout>,
    /// Distance from the left edge of the view to the reading column.
    pub column_left: f32,
}

impl ViewColumns {
    /// Compute the geometry for a view `view_width` points wide at `text_factor`.
    #[must_use]
    pub fn for_view(view_width: f32, text_factor: f32) -> Self {
        let text_factor = clamp_zoom(text_factor);
        let layout = text_layout(view_width, text_factor);
        let (column_left, _) = column_bounds(view_width, &layout);
        Self {
            view_width,
            text_factor,
            placement: None,
            outline: true,
            layout,
            wide: wide_layout(view_width, &layout),
            column_left,
        }
    }

    /// The geometry of a view that has no turn to list: the reading column also
    /// gets the space of the outline.
    #[must_use]
    pub fn without_outline(mut self) -> Self {
        self.outline = false;
        if self.wide.take().is_some() {
            self.layout.column_width += outline_opening(self.view_width, self.layout.body_size);
            self.column_left = self.layout.side_pad;
        }
        self
    }

    /// Put the left edge of the outline and of the reading column of a wide view
    /// on whole physical pixels for a view at `placement`. The narrow form does
    /// not change.
    #[must_use]
    pub fn placed(mut self, placement: ViewPlacement) -> Self {
        self.placement = Some(placement);
        if let Some(wide) = self.wide.as_mut() {
            wide.outline_left = placement.snap_offset(wide.outline_left);
            wide.column_left = placement.snap_offset(wide.column_left);
            self.column_left = wide.column_left;
        }
        self
    }

    /// Screen x of the reading column of a wide view with a known placement.
    fn wide_column_x(&self) -> Option<f32> {
        let placement = self.placement?;
        self.wide.map(|wide| placement.left + wide.column_left)
    }

    /// Return `given` when it was computed for this width, text size and
    /// placement, and a new value if not, so a caller cannot paint with the
    /// geometry of another view. The new value keeps the choice of `given` for
    /// the outline. Without a `placement` (a caller that needs only
    /// vertical metrics) the placement of `given` is not compared.
    #[must_use]
    pub fn resolve(given: Option<Self>, view_width: f32, text_factor: f32, placement: Option<ViewPlacement>) -> Self {
        let text_factor = clamp_zoom(text_factor);
        let outline = given.is_none_or(|columns| columns.outline);
        given
            .filter(|columns| {
                columns.view_width.to_bits() == view_width.to_bits()
                    && columns.text_factor.to_bits() == text_factor.to_bits()
                    && placement.is_none_or(|wanted| columns.placement.is_some_and(|have| have.same_as(wanted)))
            })
            .unwrap_or_else(|| {
                let mut columns = Self::for_view(view_width, text_factor);
                if !outline {
                    columns = columns.without_outline();
                }
                placement.map_or(columns, |placement| columns.placed(placement))
            })
    }
}

/// View-scaled metrics and resolved colors for one frame of conversation rendering.
#[derive(Clone, Copy, Debug)]
pub struct ConversationMetrics {
    /// `body_size / DESIGN_BODY` (`14.0`): the factor for `N * metrics.zoom` literals.
    pub zoom: f32,
    pub picture_scale: f32,
    pub theme: ResolvedTheme,
    pub column_width: f32,
    pub column_left: f32,
    /// Screen x of the reading column of a wide view with a known placement.
    /// It is on a whole physical pixel. The transcript puts the column there,
    /// because egui can move the origin of the scroll content by part of a pixel.
    pub column_x: Option<f32>,
    pub wide: Option<WideLayout>,
    /// Space above the first message: the gap of a block, the band of the static
    /// label and `top_label_gap`.
    pub scroll_pad_top: f32,
    /// Upper part of `scroll_pad_top`, free above the label like above each block.
    pub top_label_above: f32,
    /// Lower part of `scroll_pad_top`, free between the label and the first message.
    pub top_label_gap: f32,
    pub scroll_pad_bottom: f32,
    pub block_gap: f32,
    pub node_gap: f32,
    pub body_size: f32,
    pub body_line_height: f32,
    pub person_line_height: f32,
    pub person_max_width_ratio: f32,
    /// Widest message of the person in a wide column.
    pub person_max_width: f32,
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
    pub overscan: f32,
    pub tail_threshold: f32,
    /// Whether the active context has the bundled italic UI face registered.
    ///
    /// Not a field of [`LayoutInputs`](super::cache::LayoutInputs): it changes
    /// only when font definitions change, which advances `font_atlas_epoch`
    /// and clears cached layouts (`sync_atlas_epoch`).
    pub italic_face: bool,
}

impl ConversationMetrics {
    /// Height of the band in `scroll_pad_top` that holds the static label.
    pub(super) fn top_label_band(&self) -> f32 {
        self.scroll_pad_top - self.top_label_above - self.top_label_gap
    }

    /// Space from `origin_x` (the left edge of the scroll content) to the
    /// reading column. For a wide view with a known placement the column
    /// starts on its whole physical pixel, also when egui moved the origin.
    #[must_use]
    pub fn column_margin(&self, origin_x: f32) -> f32 {
        self.column_x
            .map_or(self.column_left, |column_x| (column_x - origin_x).max(0.0))
    }

    /// Construct view-scaled metrics for `view_width`, `text_factor`, and the active theme.
    #[cfg(test)]
    #[must_use]
    pub fn for_view(view_width: f32, text_factor: f32, resolved_theme: ResolvedTheme) -> Self {
        Self::for_columns(&ViewColumns::for_view(view_width, text_factor), resolved_theme)
    }

    /// Construct view-scaled metrics from the horizontal geometry of the view.
    #[must_use]
    pub fn for_columns(columns: &ViewColumns, resolved_theme: ResolvedTheme) -> Self {
        let picture_scale = columns.text_factor;
        let layout = columns.layout;
        let wide = columns.wide;
        let column_left = columns.column_left;
        let z = layout.zoom;
        let body_size = layout.body_size;
        let em = |v: f32| v * body_size;
        let code_size = em(0.78);
        Self {
            zoom: z,
            picture_scale,
            theme: resolved_theme,
            column_width: layout.column_width,
            column_left,
            column_x: columns.wide_column_x(),
            wide,
            // On the grid of egui, so the origin of the list adds no rounding of its own.
            scroll_pad_top: em(1.1).round_ui() + (TOP_LABEL_BAND * z).round_ui() + (TOP_LABEL_GAP * z).round_ui(),
            top_label_above: em(1.1).round_ui(),
            top_label_gap: (TOP_LABEL_GAP * z).round_ui(),
            scroll_pad_bottom: 10.0 * z,
            block_gap: em(1.1),
            node_gap: em(0.75),
            body_size,
            body_line_height: em(1.6),
            person_line_height: em(1.5),
            person_max_width_ratio: 0.85,
            person_max_width: em(PERSON_MAX_EM),
            bubble_radius: scale_u8(em(1.0), 1.0),
            bubble_pad_x: scale_i8(em(0.95), 1.0),
            bubble_pad_y: scale_i8(em(0.6), 1.0),
            block_radius: scale_u8(em(0.67), 1.0),
            card_radius: scale_u8(12.0, z),
            chip_radius: scale_u8(8.0, z),
            code_size,
            code_line_height: code_size * 1.6,
            code_header_height: em(1.9),
            inline_code_size: em(0.86),
            table_text_size: em(0.9),
            table_cell_pad_x: 12.0 * z,
            table_cell_pad_y: em(0.5),
            list_indent: em(1.45),
            list_item_gap: em(0.3),
            task_checkbox_size: 15.0 * z,
            task_gap: 9.0 * z,
            quote_bar_width: (3.0 * z).max(1.5),
            quote_pad_left: 12.0 * z,
            tool_summary_height: em(1.75),
            tool_row_min_height: 32.0 * z,
            question_option_min_height: 32.0 * z,
            status_height: 28.0 * z,
            overscan: 120.0 * z,
            tail_threshold: 16.0 * z,
            italic_face: false,
        }
    }

    /// Set whether the active context has the bundled italic UI face registered.
    #[must_use]
    pub const fn with_italic_face(mut self, italic_face: bool) -> Self {
        self.italic_face = italic_face;
        self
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
        let factor = match level {
            1 => 1.5,
            2 => 1.25,
            3 => 1.1,
            _ => 1.0,
        };
        FontId::proportional(self.body_size * factor)
    }

    #[must_use]
    pub fn heading_line_height(&self, level: u8) -> f32 {
        let font_size = self.heading_font(level).size;
        let factor = match level {
            1 => 1.25,
            2 => 1.3,
            3 => 1.4,
            _ => 1.5,
        };
        font_size * factor
    }

    #[must_use]
    pub fn heading_space_above(&self, level: u8) -> f32 {
        let factor = match level {
            1 => 0.95,
            2 => 0.85,
            3 => 0.7,
            _ => 0.55,
        };
        self.body_size * factor
    }

    #[must_use]
    pub fn heading_color(level: u8) -> Color32 {
        if level >= 6 { theme::FG_SOFT() } else { theme::FG() }
    }

    #[must_use]
    pub fn person_bubble_fill() -> Color32 {
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.10)
    }

    /// Widest person bubble inside `column_width`. In a wide column the bubble
    /// stops at `person_max_width`.
    #[must_use]
    pub(super) fn person_bubble_width(&self, column_width: f32) -> f32 {
        (column_width * self.person_max_width_ratio)
            .min(self.person_max_width)
            .max(80.0)
            .min(column_width)
    }

    #[must_use]
    pub fn person_bubble_margin(&self, column_width: f32) -> Margin {
        // Both margins together use at most one eighth of the actual column before rounding.
        let pad_x = self.bubble_pad_x.min(scale_i8(column_width / 16.0, 1.0));
        Margin::symmetric(pad_x, self.bubble_pad_y)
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

/// Opacity of the messages above the newest clear line. The body text keeps a contrast of
/// 4.5:1 or more with it, on the panel and in a person bubble.
#[must_use]
pub(super) const fn cleared_opacity(resolved_theme: ResolvedTheme) -> f32 {
    match resolved_theme {
        ResolvedTheme::Dark => 0.60,
        ResolvedTheme::Light => 0.65,
    }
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
    use super::{
        AUTO_BODY_MAX, AUTO_BODY_MIN, AUTO_BODY_REGULAR, ConversationMetrics, DESIGN_BODY, SIDE_PAD_EM, auto_body_size,
        muted_text, text_layout,
    };
    use crate::test_egui::with_theme;
    use crate::theme::{self, ResolvedTheme};

    #[test]
    fn auto_body_size_steps_monotone_and_non_finite() {
        assert_eq!(auto_body_size(476.0), 15.0);
        assert_eq!(auto_body_size(687.0), 15.0);
        assert_eq!(auto_body_size(688.0), 16.0);
        assert_eq!(auto_body_size(730.0), 16.0);
        assert_eq!(auto_body_size(731.0), 17.0);
        assert_eq!(auto_body_size(773.0), 17.0);
        assert_eq!(auto_body_size(774.0), 18.0);
        assert_eq!(auto_body_size(1816.0), 18.0);

        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -100.0, 0.0] {
            assert_eq!(auto_body_size(bad), AUTO_BODY_MIN);
        }

        let mut prev = AUTO_BODY_MIN;
        for w in 0..=2400_u16 {
            let size = auto_body_size(f32::from(w));
            assert!(size >= prev, "width {w}: body size decreased from {prev} to {size}");
            assert!((AUTO_BODY_MIN..=AUTO_BODY_REGULAR).contains(&size));
            prev = size;
        }
    }

    #[test]
    fn column_fills_the_view_less_side_padding_and_outline_at_every_design_width() {
        for (width, expected_body, expected_col) in [
            (320.0_f32, 15.0_f32, 275.0_f32),
            (520.0, 15.0, 475.0),
            (700.0, 16.0, 652.0),
            (740.0, 17.0, 689.0),
            (800.0, 18.0, 746.0),
            (936.0, 18.0, 882.0),
            (1200.0, 18.0, 1146.0),
            // The outline opens here: the column keeps its width.
            (1296.0, 18.0, 1242.0),
            (1450.0, 18.0, 1242.0),
            (1611.0, 18.0, 1242.0),
            (1680.0, 18.0, 1311.0),
            (2400.0, 19.0, 2010.5),
            (3400.0, 21.0, 2969.5),
            (5000.0, 22.0, 4549.0),
        ] {
            let layout = text_layout(width, 1.0);
            assert_eq!(layout.body_size, expected_body, "width={width}");
            assert_eq!(layout.zoom, expected_body / DESIGN_BODY, "width={width}");
            assert_eq!(layout.side_pad, SIDE_PAD_EM * expected_body, "width={width}");
            assert_eq!(layout.column_width, expected_col, "width={width}");
        }

        let tiny = text_layout(60.0, 1.0);
        assert_eq!(tiny.body_size, 15.0);
        assert_eq!(tiny.column_width, 80.0);

        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let layout = text_layout(bad, 1.0);
            assert_eq!(layout.body_size, AUTO_BODY_MIN);
            assert_eq!(layout.column_width, 80.0);
        }

        for w in 150..=5120_u16 {
            let width = f32::from(w);
            let layout = text_layout(width, 1.0);
            assert!(
                layout.column_width <= width - 2.0 * layout.side_pad + 1e-3,
                "width={width}: column {} exceeded view less padding {}",
                layout.column_width,
                width - 2.0 * layout.side_pad
            );
        }
    }

    #[test]
    fn text_grows_moderately_in_a_very_wide_view_and_never_shrinks_there() {
        for factor in [0.8, 1.0, 1.25, 1.5, 2.0] {
            let mut prev = 0.0;
            for w in 150..=5120_u16 {
                let size = text_layout(f32::from(w), factor).body_size;
                assert!(size >= prev, "factor={factor} width={w}: {prev} -> {size}");
                assert!(prev == 0.0 || size - prev <= factor + 0.5, "factor={factor} width={w}");
                assert!(size <= AUTO_BODY_MAX * factor + 0.25);
                prev = size;
            }
        }
        // Larger text keeps the regular size longer: the width has to pay for it.
        assert_eq!(text_layout(2400.0, 1.5).body_size, 27.0);
        assert_eq!(text_layout(5000.0, 1.5).body_size, 31.0);
    }

    #[test]
    fn for_view_populates_em_scale_and_picture_scale() {
        let m = ConversationMetrics::for_view(936.0, 1.0, ResolvedTheme::Dark);
        assert_eq!(m.body_size, 18.0);
        assert_eq!(m.column_width, 882.0);
        assert_eq!(text_layout(936.0, 1.0).side_pad, 27.0);
        assert_eq!(m.picture_scale, 1.0);
        assert!((m.zoom - 18.0 / 14.0).abs() < 1e-6);
        assert!((m.heading_font(1).size - 27.0).abs() < 1e-4);
        assert!((m.heading_line_height(1) - 27.0 * 1.25).abs() < 1e-4);
        assert!((m.heading_space_above(1) - 18.0 * 0.95).abs() < 1e-4);
        assert!((m.code_size - 18.0 * 0.78).abs() < 1e-4);
        assert!((m.code_line_height - 18.0 * 0.78 * 1.6).abs() < 1e-4);
        assert!((m.inline_code_size - 18.0 * 0.86).abs() < 1e-4);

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
