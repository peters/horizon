//! Single source of truth for panel head geometry (one-row and two-row heads),
//! row 1 and row 2 item layout, and shared cast/sync chip anchor coordinates.

use egui::{FontId, Painter, Pos2, Rect, pos2};
use horizon_core::{Attention, PanelKind};

use super::mirror::{MirrorHeadInput, MirrorHeadLayout, place_mirror_items};
use super::tool::TOOL_HEIGHT;
use crate::theme;
use crate::typeface::{self, Weight};

#[cfg(test)]
mod tests;
mod tools;

use tools::place_tools_cluster;

/// Height of row 1 (title, status, close).
#[cfg(test)]
pub(in crate::app) const ROW1_HEIGHT: f32 = horizon_core::PANEL_HEAD_ROW1_HEIGHT;
/// Height of row 2 (view tabs, tools), present only when view tabs are shown.
#[cfg(test)]
pub(in crate::app) const ROW2_HEIGHT: f32 = horizon_core::PANEL_HEAD_ROW2_HEIGHT;
/// Panel outer corner radius.
pub(in crate::app) const PANEL_CORNER_RADIUS: u8 = 10;
/// Horizontal padding in wide panels.
pub(in crate::app) const HEAD_PAD_WIDE: f32 = 16.0;
/// Horizontal padding in narrow panels (width < `NARROW_PAD_THRESHOLD`).
pub(in crate::app) const HEAD_PAD_NARROW: f32 = 12.0;
/// Panel width below which horizontal padding drops from 16 to 12.
pub(in crate::app) const NARROW_PAD_THRESHOLD: f32 = 360.0;
/// Close button hit-target size (28 x 28 square).
pub(in crate::app) const CLOSE_HIT_SIZE: f32 = 28.0;
/// Right overhang of the 28 x 28 close hit box into the row padding so the 9 x 9
/// glyph aligns visually with the hairline edge (matches `.exit { margin-right: -7px }`).
const CLOSE_RIGHT_INSET_ADJUST: f32 = 7.0;
/// Cast control height.
pub(in crate::app) const CAST_HEIGHT: f32 = TOOL_HEIGHT;
/// Panel width below which the Cast button shows only its glyph.
pub(in crate::app) const CAST_COMPACT_THRESHOLD: f32 = 420.0;
/// Panel width below which the Details button shows only its glyph.
pub(in crate::app) const DETAILS_COMPACT_THRESHOLD: f32 = CAST_COMPACT_THRESHOLD;
/// Panel width below which the Text size tool shows only its compact `Aa` glyph.
pub(in crate::app) const TEXT_SIZE_COMPACT_THRESHOLD: f32 = CAST_COMPACT_THRESHOLD;
/// Gap between tools in the right-aligned tools cluster (history, Cast, mirror tools).
pub(in crate::app) const TOOLS_GAP: f32 = 4.0;
/// Gap between the title and the right-side status/tools cluster.
pub(in crate::app) const TITLE_RIGHT_GAP: f32 = 12.0;
/// Gap between the painted title and the plain session id text.
pub(in crate::app) const SESSION_ID_GAP: f32 = 10.0;
/// Minimum title width required to keep the session id visible.
pub(in crate::app) const SESSION_ID_MIN_TITLE_WIDTH: f32 = 12.0;
/// Workspace accent dot radius.
pub(in crate::app) const ACCENT_DOT_RADIUS: f32 = 3.5;
/// Gap between the workspace accent dot and the title text.
const ACCENT_DOT_TITLE_GAP: f32 = 8.0;
/// Gap between the status element and the close hit square.
const STATUS_CLOSE_GAP: f32 = 6.0;
/// Gap between the tools cluster (when in row 1) and the status element.
pub(super) const TOOLS_STATUS_GAP: f32 = 10.0;
/// Gap between mirror chips and the element to their right.
const MIRROR_CHIPS_GAP: f32 = 8.0;
/// Minimum title width before dropping the history readout in row 1.
pub(super) const MIN_TITLE_FOR_ROW1_HISTORY: f32 = 48.0;
/// Minimum title width before dropping the status word (except `NeedsYou`).
const MIN_TITLE_FOR_STATUS_WORD: f32 = 48.0;
/// Minimum gap between the Terminal tab and the history readout in row 2.
pub(super) const ROW2_TABS_TOOLS_GAP: f32 = 12.0;

/// Status mark widths and chip metrics.
pub(in crate::app) const WORKING_RING_DIAMETER: f32 = 9.0;
pub(in crate::app) const STATUS_DOT_DIAMETER: f32 = 6.0;
pub(in crate::app) const STATUS_MARK_LABEL_GAP: f32 = 6.0;
pub(in crate::app) const NEEDS_YOU_CHIP_HEIGHT: f32 = 22.0;
pub(in crate::app) const NEEDS_YOU_CHIP_RADIUS: u8 = 11;
pub(in crate::app) const NEEDS_YOU_PAD_LEFT: f32 = 8.0;
pub(in crate::app) const NEEDS_YOU_PAD_RIGHT: f32 = 9.0;
pub(in crate::app) const NEEDS_YOU_DIAMOND_SIZE: f32 = 5.0;

/// Whether a panel of `kind` shows the row-2 view tabs under `conversation_view_enabled`.
#[must_use]
pub(in crate::app) const fn panel_shows_view_tabs(kind: PanelKind, conversation_view_enabled: bool) -> bool {
    conversation_view_enabled && kind.conversation_agent_kind().is_some()
}

/// Pure geometry of a panel head (row 1 and optional row 2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::app) struct PanelHead {
    pub has_row2: bool,
    pub boost: f32,
    pub height: f32,
    pub pad_x: f32,
    pub head_rect: Rect,
    pub row1: Rect,
    pub row2: Option<Rect>,
    pub close_rect: Rect,
}

impl PanelHead {
    #[cfg(test)]
    #[must_use]
    pub(in crate::app) const fn height_for(has_row2: bool) -> f32 {
        if has_row2 {
            ROW1_HEIGHT + ROW2_HEIGHT
        } else {
            ROW1_HEIGHT
        }
    }

    #[cfg(test)]
    #[must_use]
    pub(in crate::app) const fn height_for_panel(kind: PanelKind, conversation_view_enabled: bool) -> f32 {
        Self::height_for(panel_shows_view_tabs(kind, conversation_view_enabled))
    }

    #[must_use]
    pub(in crate::app) fn pad_x_for_width(panel_width: f32) -> f32 {
        if panel_width < NARROW_PAD_THRESHOLD {
            HEAD_PAD_NARROW
        } else {
            HEAD_PAD_WIDE
        }
    }

    #[cfg(test)]
    #[must_use]
    pub(in crate::app) fn for_rect(panel_rect: Rect, has_row2: bool) -> Self {
        Self::for_rect_with_boost(panel_rect, has_row2, 1.0)
    }

    #[must_use]
    pub(in crate::app) fn for_rect_with_boost(panel_rect: Rect, has_row2: bool, boost: f32) -> Self {
        let boost = horizon_core::sanitize_chrome_boost(boost);
        let heights = horizon_core::PanelChromeHeights::new(has_row2, 0.0, 0.0, boost);
        let height = heights.head;
        let pad_x = Self::pad_x_for_width(panel_rect.width()) * boost;
        let head_rect = Rect::from_min_max(panel_rect.min, pos2(panel_rect.max.x, panel_rect.min.y + height));
        let row1 = Rect::from_min_max(panel_rect.min, pos2(panel_rect.max.x, panel_rect.min.y + heights.row1));
        let row2 = has_row2.then(|| Rect::from_min_max(pos2(panel_rect.min.x, row1.max.y), head_rect.max));
        let close_hit = CLOSE_HIT_SIZE * boost;
        let close_right = (row1.max.x - pad_x + CLOSE_RIGHT_INSET_ADJUST * boost).min(row1.max.x - 2.0 * boost);
        let close_rect = Rect::from_min_max(
            pos2(close_right - close_hit, row1.center().y - close_hit * 0.5),
            pos2(close_right, row1.center().y + close_hit * 0.5),
        );
        Self {
            has_row2,
            boost,
            height,
            pad_x,
            head_rect,
            row1,
            row2,
            close_rect,
        }
    }

    /// Left and right x-coordinates of the row-2 hairline (inset by `pad_x` on both sides).
    #[must_use]
    pub(in crate::app) fn hairline_span(&self) -> Option<(f32, f32, f32)> {
        let row2 = self.row2?;
        Some((row2.min.x + self.pad_x, row2.max.x - self.pad_x, row2.min.y))
    }
}

/// Cached widths of static head labels, invalidated on theme, scale, or boost change.
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::app) struct HeadLabelWidths {
    theme: Option<theme::ResolvedTheme>,
    pixels_per_point_bits: u32,
    boost_bits: u32,
    pub cast_word: f32,
    pub details_word: f32,
    pub fit_word: f32,
    pub fitted_word: f32,
    pub working_word: f32,
    pub done_word: f32,
    pub background_word: f32,
    pub needs_you_word: f32,
}

impl HeadLabelWidths {
    pub(in crate::app) fn invalidate(&mut self) {
        self.theme = None;
        self.pixels_per_point_bits = 0;
        self.boost_bits = 0;
    }

    pub(in crate::app) fn measure(&mut self, painter: &Painter, boost: f32) -> StaticLabelWidths {
        let boost = horizon_core::sanitize_chrome_boost(boost);
        let current = theme::current_theme();
        let ppp_bits = painter.ctx().pixels_per_point().to_bits();
        let boost_bits = boost.to_bits();
        if self.theme != Some(current) || self.pixels_per_point_bits != ppp_bits || self.boost_bits != boost_bits {
            self.theme = Some(current);
            self.pixels_per_point_bits = ppp_bits;
            self.boost_bits = boost_bits;
            let regular = FontId::proportional(12.5 * boost);
            let fg = theme::FG();
            self.cast_word = painter
                .layout_no_wrap("Cast".to_owned(), regular.clone(), fg)
                .size()
                .x
                .ceil();
            self.details_word = painter
                .layout_no_wrap("Details".to_owned(), regular.clone(), fg)
                .size()
                .x
                .ceil();
            self.fit_word = painter
                .layout_no_wrap("Fit".to_owned(), regular.clone(), fg)
                .size()
                .x
                .ceil();
            self.fitted_word = painter
                .layout_no_wrap("Fitted".to_owned(), regular.clone(), fg)
                .size()
                .x
                .ceil();
            self.working_word = painter
                .layout_no_wrap("Working".to_owned(), regular.clone(), fg)
                .size()
                .x
                .ceil();
            self.done_word = painter
                .layout_no_wrap("Done".to_owned(), regular.clone(), fg)
                .size()
                .x
                .ceil();
            self.background_word = painter
                .layout_no_wrap("Background".to_owned(), regular, fg)
                .size()
                .x
                .ceil();
            let needs_job = egui::text::LayoutJob::single_section(
                "Needs you".to_owned(),
                typeface::format(
                    &FontId::proportional(super::status::NEEDS_YOU_FONT_SIZE * boost),
                    fg,
                    Weight::Semibold,
                ),
            );
            self.needs_you_word = painter.layout_job(needs_job).size().x.ceil();
        }
        StaticLabelWidths {
            cast: self.cast_word,
            details: self.details_word,
            fit: self.fit_word,
            fitted: self.fitted_word,
            working: self.working_word,
            done: self.done_word,
            background: self.background_word,
            needs_you: self.needs_you_word,
        }
    }
}

/// Measured widths of static head labels (in canvas points).
#[derive(Clone, Copy, Debug)]
pub(in crate::app) struct StaticLabelWidths {
    pub cast: f32,
    pub details: f32,
    pub fit: f32,
    pub fitted: f32,
    pub working: f32,
    pub done: f32,
    pub background: f32,
    pub needs_you: f32,
}

impl StaticLabelWidths {
    /// Deterministic fallback widths for headless unit tests without a font atlas.
    #[cfg(test)]
    #[must_use]
    pub(in crate::app) const fn approx_default() -> Self {
        Self {
            cast: 28.0,
            details: 40.0,
            fit: 16.0,
            fitted: 36.0,
            working: 49.0,
            done: 31.0,
            background: 71.0,
            needs_you: 62.0,
        }
    }

    #[must_use]
    pub(in crate::app) const fn attention_word_width(self, attention: Attention) -> f32 {
        match attention {
            Attention::Idle => 0.0,
            Attention::Working => self.working,
            Attention::Background => self.background,
            Attention::Done => self.done,
            Attention::NeedsYou => self.needs_you,
        }
    }
}

/// Width of the attention status element (with or without its word).
#[must_use]
pub(in crate::app) fn attention_status_width(
    attention: Attention,
    show_word: bool,
    widths: StaticLabelWidths,
    boost: f32,
) -> f32 {
    match attention {
        Attention::Idle => 0.0,
        Attention::NeedsYou => {
            (NEEDS_YOU_PAD_LEFT + NEEDS_YOU_DIAMOND_SIZE + STATUS_MARK_LABEL_GAP + NEEDS_YOU_PAD_RIGHT) * boost
                + widths.needs_you
        }
        Attention::Working => {
            if show_word {
                (WORKING_RING_DIAMETER + STATUS_MARK_LABEL_GAP) * boost + widths.working
            } else {
                WORKING_RING_DIAMETER * boost
            }
        }
        Attention::Done | Attention::Background => {
            if show_word {
                (STATUS_DOT_DIAMETER + STATUS_MARK_LABEL_GAP) * boost + widths.attention_word_width(attention)
            } else {
                STATUS_DOT_DIAMETER * boost
            }
        }
    }
}

/// Inputs for laying out row 1 and row 2 of a panel head.
#[derive(Clone, Copy, Debug)]
pub(in crate::app) struct HeadLayoutInput {
    pub has_workspace_accent: bool,
    pub attention: Attention,
    pub ssh_label_width: Option<f32>,
    pub session_id_width: Option<f32>,
    pub history_width: Option<f32>,
    /// Full canvas-point width of the row-2 Text size tool when Conversation view shows.
    pub text_size_full_width: Option<f32>,
    /// Whether to place the row-2 Find tool (Conversation view without fallback, non-mirrored).
    pub show_find: bool,
    pub show_cast: bool,
    /// Right edge of the view tabs in row 2 (only meaningful when `head.has_row2`).
    pub row2_tabs_right: f32,
    /// Mirrored panel head items (`None` for local panels).
    pub mirror: Option<MirrorHeadInput>,
    pub static_widths: StaticLabelWidths,
}

/// Computed rectangles for all items in a panel head.
#[derive(Clone, Copy, Debug)]
pub(in crate::app) struct HeadLayout {
    pub head: PanelHead,
    pub accent_dot_center: Option<Pos2>,
    pub title_start_x: f32,
    /// Maximum right x for the title (before session id if shown, else before right cluster).
    pub title_max_right: f32,
    /// Where the session id starts if it fits (placed after the painted title, capped at `title_max_right`).
    pub session_id_fits: bool,
    /// Rightmost x where the session id may end (inside row 1, left of right cluster).
    #[cfg(test)]
    pub session_id_max_right: f32,
    /// Status element rect in row 1 (attention or SSH), if any.
    pub attention_rect: Option<Rect>,
    pub attention_show_word: bool,
    pub ssh_rect: Option<Rect>,
    pub ssh_show_word: bool,
    /// Details button rect (in row 2 when `head.has_row2`, else in row 1), if it fits.
    pub details_rect: Option<Rect>,
    pub details_show_word: bool,
    /// Cast button rect (in row 2 when `head.has_row2`, else in row 1), if `show_cast` and it fits.
    #[cfg(any(target_os = "linux", test))]
    pub cast_rect: Option<Rect>,
    #[cfg(any(target_os = "linux", test))]
    pub cast_show_word: bool,
    /// Text size tool rect (in row 2 while Conversation view shows), if it fits.
    pub text_size_rect: Option<Rect>,
    pub text_size_show_word: bool,
    /// Find tool rect (in row 2 while Conversation view shows), if it fits.
    pub find_rect: Option<Rect>,
    /// History readout rect (in row 2 when `head.has_row2`, else in row 1), if shown and fits.
    pub history_rect: Option<Rect>,
    /// Computed slots for mirrored panel head items in row 1.
    pub mirror: MirrorHeadLayout,
}

impl HeadLayout {
    /// Left edge of the rightmost row-2 tools cluster (history / Cast / Details),
    /// minus the standard tabs-to-tools gap, for clipping inline row-2 notices.
    #[must_use]
    pub(in crate::app) fn row2_inline_max_x(&self) -> f32 {
        let Some(row2) = self.head.row2 else {
            return 0.0;
        };
        let gap = ROW2_TABS_TOOLS_GAP * self.head.boost;
        let mut right = row2.max.x - self.head.pad_x;
        if let Some(rect) = self.history_rect {
            right = right.min(rect.min.x - gap);
        }
        if let Some(rect) = self.find_rect {
            right = right.min(rect.min.x - gap);
        }
        if let Some(rect) = self.text_size_rect {
            right = right.min(rect.min.x - gap);
        }
        #[cfg(any(target_os = "linux", test))]
        if let Some(rect) = self.cast_rect {
            right = right.min(rect.min.x - gap);
        }
        if let Some(rect) = self.details_rect {
            right = right.min(rect.min.x - gap);
        }
        right
    }

    /// Compute non-overlapping rectangles for row 1 and (when present) row 2.
    #[must_use]
    pub(in crate::app) fn compute(head: PanelHead, input: HeadLayoutInput) -> Self {
        let boost = head.boost;
        let row1 = head.row1;
        let panel_w = head.head_rect.width();

        let (accent_dot_center, title_start_x) = if input.has_workspace_accent {
            let dot_r = ACCENT_DOT_RADIUS * boost;
            let cx = row1.min.x + head.pad_x + dot_r;
            (
                Some(pos2(cx, row1.center().y)),
                cx + dot_r + ACCENT_DOT_TITLE_GAP * boost,
            )
        } else {
            (None, row1.min.x + head.pad_x)
        };

        // 1. Right side of row 1: close button is already placed in `head.close_rect`.
        let mut row1_cursor = head.close_rect.min.x - STATUS_CLOSE_GAP * boost;

        // 2. Status element in row 1 (Attention, and/or SSH connection status).
        let (attention_rect, attention_show_word) = place_attention_in_row1(
            row1,
            &mut row1_cursor,
            title_start_x,
            input.attention,
            input.static_widths,
            boost,
        );
        let (ssh_rect, ssh_show_word) = place_ssh_in_row1(
            row1,
            &mut row1_cursor,
            title_start_x,
            attention_rect.is_some(),
            input.ssh_label_width,
            boost,
        );

        // 3. Tools cluster: row 2 when present, else row 1 left of status.
        let tools = place_tools_cluster(
            head,
            panel_w,
            &mut row1_cursor,
            title_start_x,
            attention_rect.is_some() || ssh_rect.is_some(),
            input,
        );

        // 4. Mirrored panel head items sit left of the row-1 right cluster (status + row-1 tools).
        let mirror = if let Some(mirror_input) = input.mirror {
            let mirror_gap = MIRROR_CHIPS_GAP * boost;
            let mirror_right_edge =
                if attention_rect.is_some() || ssh_rect.is_some() || (!head.has_row2 && tools.leftmost_x.is_some()) {
                    row1_cursor - mirror_gap
                } else {
                    head.close_rect.min.x - mirror_gap
                };
            let (mirror_layout, next_cursor) = place_mirror_items(
                row1,
                mirror_right_edge,
                title_start_x,
                mirror_input,
                input.static_widths,
                boost,
            );
            if mirror_layout.leftmost_x().is_some() {
                row1_cursor = next_cursor;
            }
            mirror_layout
        } else {
            MirrorHeadLayout::default()
        };

        // 5. Title and optional session id.
        let title_area_right = (row1_cursor - TITLE_RIGHT_GAP * boost).max(title_start_x);
        let avail_for_title = (title_area_right - title_start_x).max(0.0);
        let sid_gap = SESSION_ID_GAP * boost;
        let sid_min_title = SESSION_ID_MIN_TITLE_WIDTH * boost;
        let (session_id_fits, title_max_right) = match input.session_id_width {
            Some(sid_w) if avail_for_title >= sid_min_title + sid_gap + sid_w => {
                (true, (title_area_right - sid_gap - sid_w).max(title_start_x))
            }
            _ => (false, title_area_right),
        };

        Self {
            head,
            accent_dot_center,
            title_start_x,
            title_max_right,
            session_id_fits,
            #[cfg(test)]
            session_id_max_right: title_area_right,
            attention_rect,
            attention_show_word,
            ssh_rect,
            ssh_show_word,
            details_rect: tools.details_rect,
            details_show_word: tools.details_show_word,
            #[cfg(any(target_os = "linux", test))]
            cast_rect: tools.cast_rect,
            #[cfg(any(target_os = "linux", test))]
            cast_show_word: tools.cast_show_word,
            text_size_rect: tools.text_size_rect,
            text_size_show_word: tools.text_size_show_word,
            find_rect: tools.find_rect,
            history_rect: tools.history_rect,
            mirror,
        }
    }
}

fn place_attention_in_row1(
    row1: Rect,
    row1_cursor: &mut f32,
    title_start_x: f32,
    attention: Attention,
    static_widths: StaticLabelWidths,
    boost: f32,
) -> (Option<Rect>, bool) {
    if attention == Attention::Idle {
        return (None, false);
    }
    let full_w = attention_status_width(attention, true, static_widths, boost);
    let show_word = attention == Attention::NeedsYou
        || *row1_cursor - full_w - TITLE_RIGHT_GAP * boost - title_start_x >= MIN_TITLE_FOR_STATUS_WORD * boost;
    let width = attention_status_width(attention, show_word, static_widths, boost);
    let height = if attention == Attention::NeedsYou {
        NEEDS_YOU_CHIP_HEIGHT * boost
    } else {
        20.0 * boost
    };
    let left = (*row1_cursor - width).max(title_start_x);
    let rect = Rect::from_min_max(
        pos2(left, row1.center().y - height * 0.5),
        pos2((*row1_cursor).max(left), row1.center().y + height * 0.5),
    );
    *row1_cursor = rect.min.x;
    (Some(rect), show_word)
}

fn place_ssh_in_row1(
    row1: Rect,
    row1_cursor: &mut f32,
    title_start_x: f32,
    has_attention: bool,
    ssh_label_width: Option<f32>,
    boost: f32,
) -> (Option<Rect>, bool) {
    let Some(label_w) = ssh_label_width else {
        return (None, false);
    };
    if has_attention {
        *row1_cursor -= TOOLS_STATUS_GAP * boost;
    }
    let full_w = (STATUS_DOT_DIAMETER + STATUS_MARK_LABEL_GAP) * boost + label_w;
    let show_word =
        *row1_cursor - full_w - TITLE_RIGHT_GAP * boost - title_start_x >= MIN_TITLE_FOR_STATUS_WORD * boost;
    let width = if show_word { full_w } else { STATUS_DOT_DIAMETER * boost };
    let left = (*row1_cursor - width).max(title_start_x);
    let half_h = 10.0 * boost;
    let rect = Rect::from_min_max(
        pos2(left, row1.center().y - half_h),
        pos2((*row1_cursor).max(left), row1.center().y + half_h),
    );
    *row1_cursor = rect.min.x;
    (Some(rect), show_word)
}

/// Screen-space Cast button slot recorded from a painted [`HeadLayout`].
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::app) struct CastButtonSlot {
    pub rect: Rect,
    pub show_word: bool,
    pub boost: f32,
}

/// Converts the canvas-space Cast slot reserved by [`HeadLayout`] into screen
/// space using the panel's canvas rectangle, unclipped screen rectangle, and
/// canvas zoom scale.
#[cfg(target_os = "linux")]
#[must_use]
pub(in crate::app) fn cast_slot_to_screen(
    layout: &HeadLayout,
    panel_canvas_rect: Rect,
    panel_unclipped_screen_rect: Rect,
    scale: f32,
) -> Option<CastButtonSlot> {
    let cast_rect = layout.cast_rect?;
    let safe_scale = scale.max(0.01);
    let offset = (cast_rect.min - panel_canvas_rect.min) * safe_scale;
    let size = cast_rect.size() * safe_scale;
    Some(CastButtonSlot {
        rect: Rect::from_min_size(panel_unclipped_screen_rect.min + offset, size),
        show_word: layout.cast_show_word,
        boost: layout.head.boost,
    })
}
