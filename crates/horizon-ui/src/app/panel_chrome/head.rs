//! Single source of truth for panel head geometry (one-row and two-row heads),
//! row 1 and row 2 item layout, and shared cast/sync chip anchor coordinates.

use egui::{FontId, Painter, Pos2, Rect, pos2};
use horizon_core::{Attention, PanelKind};

use super::mirror::{MirrorHeadInput, MirrorHeadLayout, place_mirror_items};
use super::tool::{TOOL_GLYPH_SIZE, TOOL_HEIGHT, TOOL_ICON_LABEL_GAP, TOOL_PAD_X};
use crate::theme;
use crate::typeface::{self, Weight};

/// Height of row 1 (title, status, close).
pub(in crate::app) const ROW1_HEIGHT: f32 = 40.0;
/// Height of row 2 (view tabs, tools), present only when view tabs are shown.
pub(in crate::app) const ROW2_HEIGHT: f32 = 36.0;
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
const TOOLS_STATUS_GAP: f32 = 10.0;
/// Gap between mirror chips and the element to their right.
const MIRROR_CHIPS_GAP: f32 = 8.0;
/// Minimum title width before dropping the history readout in row 1.
const MIN_TITLE_FOR_ROW1_HISTORY: f32 = 48.0;
/// Minimum title width before dropping the status word (except `NeedsYou`).
const MIN_TITLE_FOR_STATUS_WORD: f32 = 48.0;
/// Minimum gap between the Terminal tab and the history readout in row 2.
const ROW2_TABS_TOOLS_GAP: f32 = 12.0;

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
    pub height: f32,
    pub pad_x: f32,
    pub head_rect: Rect,
    pub row1: Rect,
    pub row2: Option<Rect>,
    pub close_rect: Rect,
}

impl PanelHead {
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

    #[must_use]
    pub(in crate::app) fn for_rect(panel_rect: Rect, has_row2: bool) -> Self {
        let height = Self::height_for(has_row2);
        let pad_x = Self::pad_x_for_width(panel_rect.width());
        let head_rect = Rect::from_min_max(panel_rect.min, pos2(panel_rect.max.x, panel_rect.min.y + height));
        let row1 = Rect::from_min_max(panel_rect.min, pos2(panel_rect.max.x, panel_rect.min.y + ROW1_HEIGHT));
        let row2 = has_row2.then(|| Rect::from_min_max(pos2(panel_rect.min.x, row1.max.y), head_rect.max));
        let close_right = (row1.max.x - pad_x + CLOSE_RIGHT_INSET_ADJUST).min(row1.max.x - 2.0);
        let close_rect = Rect::from_min_max(
            pos2(close_right - CLOSE_HIT_SIZE, row1.center().y - CLOSE_HIT_SIZE * 0.5),
            pos2(close_right, row1.center().y + CLOSE_HIT_SIZE * 0.5),
        );
        Self {
            has_row2,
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

/// Cached widths of static head labels, invalidated on theme or scale change.
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::app) struct HeadLabelWidths {
    theme: Option<theme::ResolvedTheme>,
    pixels_per_point_bits: u32,
    pub cast_word: f32,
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
    }

    pub(in crate::app) fn measure(&mut self, painter: &Painter) -> StaticLabelWidths {
        let current = theme::current_theme();
        let ppp_bits = painter.ctx().pixels_per_point().to_bits();
        if self.theme != Some(current) || self.pixels_per_point_bits != ppp_bits {
            self.theme = Some(current);
            self.pixels_per_point_bits = ppp_bits;
            let regular = FontId::proportional(12.5);
            let fg = theme::FG();
            self.cast_word = painter
                .layout_no_wrap("Cast".to_owned(), regular.clone(), fg)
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
                typeface::format(&FontId::proportional(12.0), fg, Weight::Semibold),
            );
            self.needs_you_word = painter.layout_job(needs_job).size().x.ceil();
        }
        StaticLabelWidths {
            cast: self.cast_word,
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

/// Width of the Cast button in canvas points for a panel of `panel_width`.
#[must_use]
pub(in crate::app) fn cast_button_width(panel_width: f32, cast_word_width: f32) -> f32 {
    if panel_width < CAST_COMPACT_THRESHOLD {
        CAST_HEIGHT
    } else {
        TOOL_PAD_X * 2.0 + TOOL_GLYPH_SIZE + TOOL_ICON_LABEL_GAP + cast_word_width
    }
}

/// Width of the attention status element (with or without its word).
#[must_use]
pub(in crate::app) fn attention_status_width(attention: Attention, show_word: bool, widths: StaticLabelWidths) -> f32 {
    match attention {
        Attention::Idle => 0.0,
        Attention::NeedsYou => {
            NEEDS_YOU_PAD_LEFT + NEEDS_YOU_DIAMOND_SIZE + STATUS_MARK_LABEL_GAP + widths.needs_you + NEEDS_YOU_PAD_RIGHT
        }
        Attention::Working => {
            if show_word {
                WORKING_RING_DIAMETER + STATUS_MARK_LABEL_GAP + widths.working
            } else {
                WORKING_RING_DIAMETER
            }
        }
        Attention::Done | Attention::Background => {
            if show_word {
                STATUS_DOT_DIAMETER + STATUS_MARK_LABEL_GAP + widths.attention_word_width(attention)
            } else {
                STATUS_DOT_DIAMETER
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
    /// Cast button rect (in row 2 when `head.has_row2`, else in row 1), if `show_cast`.
    #[cfg(any(target_os = "linux", test))]
    pub cast_rect: Option<Rect>,
    #[cfg(any(target_os = "linux", test))]
    pub cast_show_word: bool,
    /// History readout rect (in row 2 when `head.has_row2`, else in row 1), if shown and fits.
    pub history_rect: Option<Rect>,
    /// Computed slots for mirrored panel head items in row 1.
    pub mirror: MirrorHeadLayout,
}

impl HeadLayout {
    /// Compute non-overlapping rectangles for row 1 and (when present) row 2.
    #[must_use]
    pub(in crate::app) fn compute(head: PanelHead, input: HeadLayoutInput) -> Self {
        let row1 = head.row1;
        let panel_w = head.head_rect.width();

        let (accent_dot_center, title_start_x) = if input.has_workspace_accent {
            let cx = row1.min.x + head.pad_x + ACCENT_DOT_RADIUS;
            (
                Some(pos2(cx, row1.center().y)),
                cx + ACCENT_DOT_RADIUS + ACCENT_DOT_TITLE_GAP,
            )
        } else {
            (None, row1.min.x + head.pad_x)
        };

        // 1. Right side of row 1: close button is already placed in `head.close_rect`.
        let mut row1_cursor = head.close_rect.min.x - STATUS_CLOSE_GAP;

        // 2. Status element in row 1 (Attention, and/or SSH connection status).
        let (attention_rect, attention_show_word) = place_attention_in_row1(
            row1,
            &mut row1_cursor,
            title_start_x,
            input.attention,
            input.static_widths,
        );
        let (ssh_rect, ssh_show_word) = place_ssh_in_row1(
            row1,
            &mut row1_cursor,
            title_start_x,
            attention_rect.is_some(),
            input.ssh_label_width,
        );

        // 3. Tools cluster: row 2 when present, else row 1 left of status.
        let (cast_rect, history_rect) = place_tools_cluster(
            head,
            panel_w,
            &mut row1_cursor,
            title_start_x,
            attention_rect.is_some() || ssh_rect.is_some(),
            input,
        );

        // 4. Mirrored panel head items sit left of the row-1 right cluster (status + row-1 tools).
        let mirror = if let Some(mirror_input) = input.mirror {
            let mirror_right_edge = if attention_rect.is_some()
                || ssh_rect.is_some()
                || (!head.has_row2 && (cast_rect.is_some() || history_rect.is_some()))
            {
                row1_cursor - MIRROR_CHIPS_GAP
            } else {
                head.close_rect.min.x - MIRROR_CHIPS_GAP
            };
            let (mirror_layout, next_cursor) = place_mirror_items(
                row1,
                mirror_right_edge,
                title_start_x,
                mirror_input,
                input.static_widths,
            );
            if mirror_layout.leftmost_x().is_some() {
                row1_cursor = next_cursor;
            }
            mirror_layout
        } else {
            MirrorHeadLayout::default()
        };

        // 5. Title and optional session id.
        let title_area_right = (row1_cursor - TITLE_RIGHT_GAP).max(title_start_x);
        let avail_for_title = (title_area_right - title_start_x).max(0.0);
        let (session_id_fits, title_max_right) = match input.session_id_width {
            Some(sid_w) if avail_for_title >= SESSION_ID_MIN_TITLE_WIDTH + SESSION_ID_GAP + sid_w => {
                (true, (title_area_right - SESSION_ID_GAP - sid_w).max(title_start_x))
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
            #[cfg(any(target_os = "linux", test))]
            cast_rect,
            #[cfg(any(target_os = "linux", test))]
            cast_show_word: cast_rect.is_some() && panel_w >= CAST_COMPACT_THRESHOLD,
            history_rect,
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
) -> (Option<Rect>, bool) {
    if attention == Attention::Idle {
        return (None, false);
    }
    let full_w = attention_status_width(attention, true, static_widths);
    let show_word = attention == Attention::NeedsYou
        || *row1_cursor - full_w - TITLE_RIGHT_GAP - title_start_x >= MIN_TITLE_FOR_STATUS_WORD;
    let width = attention_status_width(attention, show_word, static_widths);
    let height = if attention == Attention::NeedsYou {
        NEEDS_YOU_CHIP_HEIGHT
    } else {
        20.0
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
) -> (Option<Rect>, bool) {
    let Some(label_w) = ssh_label_width else {
        return (None, false);
    };
    if has_attention {
        *row1_cursor -= TOOLS_STATUS_GAP;
    }
    let full_w = STATUS_DOT_DIAMETER + STATUS_MARK_LABEL_GAP + label_w;
    let show_word = *row1_cursor - full_w - TITLE_RIGHT_GAP - title_start_x >= MIN_TITLE_FOR_STATUS_WORD;
    let width = if show_word { full_w } else { STATUS_DOT_DIAMETER };
    let left = (*row1_cursor - width).max(title_start_x);
    let rect = Rect::from_min_max(
        pos2(left, row1.center().y - 10.0),
        pos2((*row1_cursor).max(left), row1.center().y + 10.0),
    );
    *row1_cursor = rect.min.x;
    (Some(rect), show_word)
}

fn place_tools_cluster(
    head: PanelHead,
    panel_w: f32,
    row1_cursor: &mut f32,
    title_start_x: f32,
    has_status: bool,
    input: HeadLayoutInput,
) -> (Option<Rect>, Option<Rect>) {
    if let Some(row2) = head.row2 {
        let right_edge = row2.max.x - head.pad_x
            + if input.show_cast && panel_w >= CAST_COMPACT_THRESHOLD {
                TOOL_PAD_X
            } else {
                0.0
            };
        layout_tools_in_row(
            row2,
            panel_w,
            right_edge,
            input.row2_tabs_right + ROW2_TABS_TOOLS_GAP,
            input.show_cast,
            input.history_width,
            input.static_widths.cast,
        )
    } else {
        let tools_right = if has_status {
            *row1_cursor - TOOLS_STATUS_GAP
        } else {
            *row1_cursor
        };
        let min_left_for_history = title_start_x + MIN_TITLE_FOR_ROW1_HISTORY + TITLE_RIGHT_GAP;
        let (cast, hist) = layout_tools_in_row(
            head.row1,
            panel_w,
            tools_right,
            min_left_for_history,
            input.show_cast,
            input.history_width,
            input.static_widths.cast,
        );
        if let Some(h) = hist {
            *row1_cursor = h.min.x;
        } else if let Some(c) = cast {
            *row1_cursor = c.min.x;
        }
        (cast, hist)
    }
}

fn layout_tools_in_row(
    row: Rect,
    panel_width: f32,
    right_edge: f32,
    min_left_for_history: f32,
    show_cast: bool,
    history_width: Option<f32>,
    cast_word_width: f32,
) -> (Option<Rect>, Option<Rect>) {
    let mut cursor = right_edge.min(row.max.x - 2.0);
    let cast_rect = if show_cast {
        let w = cast_button_width(panel_width, cast_word_width);
        let left = (cursor - w).max(row.min.x);
        let rect = Rect::from_min_max(
            pos2(left, row.center().y - CAST_HEIGHT * 0.5),
            pos2(cursor.max(left), row.center().y + CAST_HEIGHT * 0.5),
        );
        cursor = rect.min.x - TOOLS_GAP;
        Some(rect)
    } else {
        None
    };

    let history_rect = history_width.and_then(|w| {
        let left = cursor - w;
        (left >= min_left_for_history && w > 0.0)
            .then(|| Rect::from_min_max(pos2(left, row.center().y - 8.0), pos2(cursor, row.center().y + 8.0)))
    });

    (cast_rect, history_rect)
}

/// Screen-space Cast button slot recorded from a painted [`HeadLayout`].
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::app) struct CastButtonSlot {
    pub rect: Rect,
    pub show_word: bool,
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
    })
}

#[cfg(test)]
mod tests {
    use egui::{Pos2, Rect, Vec2};
    use horizon_core::{Attention, PanelKind};

    #[cfg(target_os = "linux")]
    use super::cast_slot_to_screen;
    use super::{
        CAST_COMPACT_THRESHOLD, CAST_HEIGHT, CLOSE_HIT_SIZE, HEAD_PAD_NARROW, HEAD_PAD_WIDE, HeadLayout,
        HeadLayoutInput, NARROW_PAD_THRESHOLD, PanelHead, ROW1_HEIGHT, ROW2_HEIGHT, StaticLabelWidths,
        panel_shows_view_tabs,
    };

    #[test]
    fn head_height_matches_panel_kind_and_setting() {
        assert!((PanelHead::height_for_panel(PanelKind::Claude, true) - 76.0).abs() <= f32::EPSILON);
        assert!((PanelHead::height_for_panel(PanelKind::Codex, true) - 76.0).abs() <= f32::EPSILON);
        assert!((PanelHead::height_for_panel(PanelKind::Claude, false) - 40.0).abs() <= f32::EPSILON);
        assert!((PanelHead::height_for_panel(PanelKind::Shell, true) - 40.0).abs() <= f32::EPSILON);
        assert!((PanelHead::height_for_panel(PanelKind::Ssh, true) - 40.0).abs() <= f32::EPSILON);
        assert!((PanelHead::height_for_panel(PanelKind::Browser, true) - 40.0).abs() <= f32::EPSILON);
        assert!((PanelHead::height_for_panel(PanelKind::Device, true) - 40.0).abs() <= f32::EPSILON);
        assert!(panel_shows_view_tabs(PanelKind::Claude, true));
        assert!(!panel_shows_view_tabs(PanelKind::Shell, true));
    }

    #[test]
    fn padding_switches_at_360() {
        let narrow = PanelHead::for_rect(Rect::from_min_size(Pos2::ZERO, Vec2::new(359.0, 300.0)), true);
        let wide = PanelHead::for_rect(
            Rect::from_min_size(Pos2::ZERO, Vec2::new(NARROW_PAD_THRESHOLD, 300.0)),
            true,
        );
        assert!((narrow.pad_x - HEAD_PAD_NARROW).abs() <= f32::EPSILON);
        assert!((wide.pad_x - HEAD_PAD_WIDE).abs() <= f32::EPSILON);
    }

    fn assert_no_overlap_for_case(
        head: PanelHead,
        w: f32,
        attention: Attention,
        session_id_width: Option<f32>,
        ssh_label_width: Option<f32>,
        show_cast: bool,
        static_widths: StaticLabelWidths,
    ) {
        let row2_tabs_right = head.head_rect.min.x + head.pad_x + 150.0;
        let layout = HeadLayout::compute(
            head,
            HeadLayoutInput {
                has_workspace_accent: true,
                attention,
                ssh_label_width,
                session_id_width,
                history_width: Some(54.0),
                show_cast,
                row2_tabs_right,
                mirror: None,
                static_widths,
            },
        );
        let title_rect = Rect::from_min_max(
            Pos2::new(layout.title_start_x, head.row1.min.y + 8.0),
            Pos2::new(layout.title_max_right.max(layout.title_start_x), head.row1.max.y - 8.0),
        );
        let mut row1_rects: Vec<(&str, Rect)> = vec![("close", head.close_rect)];
        if title_rect.width() > 0.0 {
            row1_rects.push(("title", title_rect));
        }
        if let Some(sid_w) = session_id_width
            && layout.session_id_fits
        {
            row1_rects.push((
                "session_id",
                Rect::from_min_max(
                    Pos2::new(layout.session_id_max_right - sid_w, head.row1.min.y + 10.0),
                    Pos2::new(layout.session_id_max_right, head.row1.max.y - 10.0),
                ),
            ));
        }
        if let Some(r) = layout.attention_rect {
            row1_rects.push(("attention", r));
        }
        if let Some(r) = layout.ssh_rect {
            row1_rects.push(("ssh", r));
        }
        if !head.has_row2 {
            if let Some(r) = layout.cast_rect {
                row1_rects.push(("cast", r));
            }
            if let Some(r) = layout.history_rect {
                row1_rects.push(("history", r));
            }
        }
        for i in 0..row1_rects.len() {
            for j in (i + 1)..row1_rects.len() {
                let (na, a) = row1_rects[i];
                let (nb, b) = row1_rects[j];
                assert!(
                    !a.intersect(b).is_positive(),
                    "row1 overlap between {na} ({a:?}) and {nb} ({b:?}) at w={w}, has_row2={}, attention={attention:?}",
                    head.has_row2
                );
            }
        }
        if attention == Attention::NeedsYou {
            assert!(layout.attention_show_word, "NeedsYou must keep its word at w={w}");
        }
        if let Some(row2) = head.row2 {
            let tabs_rect = Rect::from_min_max(
                Pos2::new(row2.min.x + head.pad_x, row2.min.y),
                Pos2::new(row2_tabs_right, row2.max.y),
            );
            if let Some(h) = layout.history_rect {
                assert!(!h.intersect(tabs_rect).is_positive(), "history overlaps tabs at w={w}");
                if let Some(c) = layout.cast_rect {
                    assert!(!h.intersect(c).is_positive(), "history overlaps cast at w={w}");
                }
            }
            if let Some(c) = layout.cast_rect {
                assert_eq!(layout.cast_show_word, w >= CAST_COMPACT_THRESHOLD);
                if w < CAST_COMPACT_THRESHOLD {
                    assert!((c.width() - CAST_HEIGHT).abs() <= f32::EPSILON);
                }
            }
        }
    }

    #[test]
    fn row1_and_row2_never_overlap_across_widths_and_states() {
        let widths = [
            320.0_f32, 340.0, 359.0, 360.0, 419.0, 420.0, 520.0, 760.0, 1200.0, 2000.0,
        ];
        let states = [
            Attention::Idle,
            Attention::Working,
            Attention::Background,
            Attention::Done,
            Attention::NeedsYou,
        ];
        let static_widths = StaticLabelWidths::approx_default();

        for &w in &widths {
            for has_row2 in [false, true] {
                let panel = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(w, 400.0));
                let head = PanelHead::for_rect(panel, has_row2);
                assert!((head.row1.height() - ROW1_HEIGHT).abs() <= f32::EPSILON);
                assert!((head.close_rect.width() - CLOSE_HIT_SIZE).abs() <= f32::EPSILON);
                assert!((head.close_rect.height() - CLOSE_HIT_SIZE).abs() <= f32::EPSILON);
                if let Some(row2) = head.row2 {
                    assert!((row2.height() - ROW2_HEIGHT).abs() <= f32::EPSILON);
                    assert!((head.height - 76.0).abs() <= f32::EPSILON);
                } else {
                    assert!((head.height - 40.0).abs() <= f32::EPSILON);
                }
                for &attention in &states {
                    for session_id_width in [None, Some(52.0)] {
                        for ssh_label_width in [None, Some(64.0)] {
                            for show_cast in [false, true] {
                                assert_no_overlap_for_case(
                                    head,
                                    w,
                                    attention,
                                    session_id_width,
                                    ssh_label_width,
                                    show_cast,
                                    static_widths,
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    // Cast controls only exist on Linux.
    #[cfg(target_os = "linux")]
    #[test]
    fn cast_screen_rect_stays_inside_head_at_multiple_zooms() {
        let static_widths = StaticLabelWidths::approx_default();
        for zoom in [0.75_f32, 1.0, 1.5] {
            for has_row2 in [false, true] {
                let panel_canvas = Rect::from_min_size(Pos2::new(12.0, 24.0), Vec2::new(600.0, 400.0));
                let panel_screen = Rect::from_min_size(Pos2::new(40.0, 50.0), panel_canvas.size() * zoom);
                let head = PanelHead::for_rect(panel_canvas, has_row2);
                let layout = HeadLayout::compute(
                    head,
                    HeadLayoutInput {
                        has_workspace_accent: false,
                        attention: Attention::Idle,
                        ssh_label_width: None,
                        session_id_width: None,
                        history_width: None,
                        show_cast: true,
                        row2_tabs_right: 0.0,
                        mirror: None,
                        static_widths,
                    },
                );
                let head_h = PanelHead::height_for(has_row2) * zoom;
                let head_screen = Rect::from_min_size(panel_screen.min, Vec2::new(panel_screen.width(), head_h));
                let slot = cast_slot_to_screen(&layout, panel_canvas, panel_screen, zoom).expect("cast slot");
                assert!(slot.show_word);
                assert!(
                    head_screen.contains_rect(slot.rect),
                    "cast rect {:?} must stay inside head {head_screen:?} (zoom={zoom}, has_row2={has_row2})",
                    slot.rect
                );
            }
        }
    }
}
