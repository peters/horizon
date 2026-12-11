//! Open-sheet `STARTED WITH` section layout, caching, and painting for
//! [`super::WhyStripState`].
//!
//! Renders the session's initial goal at the top of the sheet's left column
//! above the `WHY` heading: as a jump link matching an earlier row when
//! [`StartedWith::Ask`] is loaded, as plain text when [`StartedWith::Standalone`]
//! or unloaded, and omitted completely when [`StartedWith::Hidden`].

use std::sync::Arc;

use egui::{
    Color32, CornerRadius, CursorIcon, FontId, Galley, Pos2, Rect, Role, Sense, Stroke, StrokeKind, TextFormat, Ui,
    WidgetInfo, pos2, vec2,
};
use horizon_conversation::{BlockId, StartedWith, WhySummary, sanitize_started_with, started_with_place};

use crate::theme;

use super::super::exact_hovered;
use super::super::style;
use super::paint::{SheetPaintCtx, is_link_activated};
use super::{
    LABEL_JUMP, MIN_CONTENT_WIDTH, SHEET_HEADING_GAP, SHEET_JUMP_GAP, SHEET_ROW_PAD_X, SHEET_ROW_PAD_Y,
    WhySheetOutcome, WhyStripPalette,
};

const LABEL_STARTED_WITH: &str = "STARTED WITH";
const STARTED_WITH_MAX_ROWS: usize = 2;

/// Compact length-and-hash fingerprint of the sanitised goal text stored inside
/// [`super::layout::SheetLayoutKey`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct GoalFingerprint {
    pub len: usize,
    pub hash: u64,
}

impl GoalFingerprint {
    #[must_use]
    pub(super) fn of(text: &str) -> Self {
        if text.is_empty() {
            return Self::default();
        }
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for &byte in text.as_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        Self { len: text.len(), hash }
    }
}

/// Per-panel cache of the sanitised initial goal and its [`GoalFingerprint`],
/// updated only when the incoming raw goal string changes.
#[derive(Default)]
pub(super) struct StartedWithGoalCache {
    raw: String,
    sanitized: String,
    fingerprint: GoalFingerprint,
    #[cfg(test)]
    recomputations: u64,
}

impl StartedWithGoalCache {
    /// Return the sanitised goal text and its fingerprint, recomputing them
    /// only when `incoming` differs from the previously seen raw string.
    pub(super) fn sync(&mut self, incoming: Option<&str>) -> (&str, GoalFingerprint) {
        let next = incoming.unwrap_or("");
        if self.raw == next {
            return (&self.sanitized, self.fingerprint);
        }
        self.raw.clear();
        self.raw.push_str(next);
        if next.is_empty() {
            self.sanitized.clear();
            self.fingerprint = GoalFingerprint::default();
        } else {
            self.sanitized = sanitize_started_with(next);
            self.fingerprint = GoalFingerprint::of(&self.sanitized);
        }
        #[cfg(test)]
        {
            self.recomputations = self.recomputations.saturating_add(1);
        }
        (&self.sanitized, self.fingerprint)
    }

    #[cfg(test)]
    #[must_use]
    pub(super) const fn recomputations(&self) -> u64 {
        self.recomputations
    }
}

/// Cached layout for the open-sheet `STARTED WITH` section.
pub(super) struct CachedStartedWithSection {
    pub heading_galley: Arc<Galley>,
    pub text_galley: Arc<Galley>,
    pub jump_galley: Option<Arc<Galley>>,
    pub link_block: Option<BlockId>,
    pub body_height: f32,
    pub total_height: f32,
    #[cfg(test)]
    pub text_color: Color32,
    #[cfg(test)]
    pub heading_color: Color32,
}

/// Inputs required to build [`CachedStartedWithSection`] during a sheet layout
/// pass.
pub(super) struct StartedWithBuildParams<'a> {
    pub painter: &'a egui::Painter,
    pub summary: &'a WhySummary,
    pub sanitized_goal: &'a str,
    pub loaded_mask: u16,
    pub column_width: f32,
    pub heading_font: &'a FontId,
    pub body_font: &'a FontId,
    pub zoom: f32,
    pub palette: &'a WhyStripPalette,
}

/// Result of building the `STARTED WITH` section: the optional cached section
/// and the optional index in `summary.earlier()` to omit because it was
/// promoted into `STARTED WITH`.
pub(super) struct BuiltStartedWith {
    pub section: Option<CachedStartedWithSection>,
    pub skip_earlier_index: Option<usize>,
}

/// Test inspection probe recorded while painting the `STARTED WITH` section.
#[cfg(test)]
#[derive(Clone, Debug, Default)]
pub struct StartedWithPaintProbe {
    pub visible: bool,
    pub heading_rect: Option<Rect>,
    pub body_rect: Option<Rect>,
    pub jump_rect: Option<Rect>,
    pub link_block: Option<BlockId>,
    pub text: String,
    pub row_count: usize,
    pub elided: bool,
    pub last_row_text: String,
    pub text_color: Option<Color32>,
    pub heading_color: Option<Color32>,
    pub link_has_focus: bool,
}

/// Build the cached `STARTED WITH` section if `started_with_place` does not
/// hide it, and report which earlier row (if any) must be omitted.
pub(super) fn build_started_with_section(p: &StartedWithBuildParams<'_>) -> BuiltStartedWith {
    let place = started_with_place(p.summary, p.sanitized_goal);
    let (link_block, skip_earlier_index, text_color) = match place {
        StartedWith::Hidden => {
            return BuiltStartedWith {
                section: None,
                skip_earlier_index: None,
            };
        }
        StartedWith::Ask(ask_idx) => {
            let loaded = ask_idx < 16 && (p.loaded_mask & (1u16 << ask_idx)) != 0;
            let block = loaded
                .then(|| p.summary.asks.get(ask_idx).map(|ask| ask.block))
                .flatten();
            let color = if block.is_some() {
                p.palette.quote_text
            } else {
                p.palette.dim_label
            };
            (block, ask_idx.checked_sub(1), color)
        }
        StartedWith::Standalone => (None, None, p.palette.quote_text),
    };

    let zoom = p.zoom;
    let heading_gap = SHEET_HEADING_GAP * zoom;
    let heading_galley = p.painter.layout_no_wrap(
        LABEL_STARTED_WITH.to_owned(),
        p.heading_font.clone(),
        p.palette.dim_label,
    );

    let (text_galley, jump_galley, body_height) = if link_block.is_some() {
        let row_pad_x = SHEET_ROW_PAD_X * zoom;
        let row_pad_y = SHEET_ROW_PAD_Y * zoom;
        let jump_gap = SHEET_JUMP_GAP * zoom;
        let jump_galley = p
            .painter
            .layout_no_wrap(LABEL_JUMP.to_owned(), p.body_font.clone(), p.palette.accent);
        let text_max_w = (p.column_width - row_pad_x * 2.0 - jump_galley.size().x - jump_gap).max(MIN_CONTENT_WIDTH);
        let text_galley = p.painter.layout_job(two_line_elide_job(
            p.sanitized_goal,
            text_max_w,
            p.body_font,
            text_color,
        ));
        let body_height = text_galley.size().y.max(16.0 * zoom) + row_pad_y * 2.0;
        (text_galley, Some(jump_galley), body_height)
    } else {
        let text_max_w = p.column_width.max(MIN_CONTENT_WIDTH);
        let text_galley = p.painter.layout_job(two_line_elide_job(
            p.sanitized_goal,
            text_max_w,
            p.body_font,
            text_color,
        ));
        let body_height = text_galley.size().y;
        (text_galley, None, body_height)
    };

    let total_height = heading_galley.size().y + heading_gap + body_height;
    BuiltStartedWith {
        section: Some(CachedStartedWithSection {
            heading_galley,
            text_galley,
            jump_galley,
            link_block,
            body_height,
            total_height,
            #[cfg(test)]
            text_color,
            #[cfg(test)]
            heading_color: p.palette.dim_label,
        }),
        skip_earlier_index,
    }
}

/// Paint the cached `STARTED WITH` section at `origin`, registering its link
/// first in sheet keyboard order when [`CachedStartedWithSection::link_block`]
/// is present. Returns the Y coordinate at the bottom of the section.
pub(super) fn paint_started_with_section(
    ui: &mut Ui,
    section: &CachedStartedWithSection,
    origin: Pos2,
    column_width: f32,
    ctx: &SheetPaintCtx<'_>,
    outcome: &mut WhySheetOutcome,
    #[cfg(test)] probe: &mut StartedWithPaintProbe,
) -> f32 {
    let zoom = ctx.zoom;
    let heading_gap = SHEET_HEADING_GAP * zoom;
    let x = origin.x;
    let mut y = origin.y;

    let heading_rect = Rect::from_min_size(pos2(x, y), section.heading_galley.size());
    ui.painter().galley(
        heading_rect.min,
        Arc::clone(&section.heading_galley),
        Color32::TRANSPARENT,
    );
    y += heading_rect.height() + heading_gap;

    let body_rect = Rect::from_min_size(pos2(x, y), vec2(column_width, section.body_height));
    let mut jump_rect = None;
    let mut link_has_focus = false;

    if let Some(block) = section.link_block {
        let row_pad_x = SHEET_ROW_PAD_X * zoom;
        let row_radius = CornerRadius::same(style::scale_u8(6.0, zoom));
        let link_id = ui.make_persistent_id(("conv_why_started_with", ctx.id_salt));
        let sense = if ctx.interactive {
            Sense::click()
        } else {
            Sense::hover()
        };
        let resp = ui.interact(body_rect, link_id, sense);
        resp.widget_info(|| WidgetInfo::labeled(Role::Link, ctx.interactive, section.text_galley.text()));

        let hovered = ctx.pointer_interactive && exact_hovered(&resp, body_rect);
        let painter = ui.painter();
        if hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            painter.rect_filled(body_rect, row_radius, theme::alpha(theme::PANEL_BG_ALT(), 160));
        }
        if resp.has_focus() {
            painter.rect_stroke(body_rect, row_radius, Stroke::new(1.5, theme::FG()), StrokeKind::Inside);
            outcome.sheet_has_focus = true;
            link_has_focus = true;
        }
        let text_pos = pos2(
            body_rect.min.x + row_pad_x,
            body_rect.center().y - section.text_galley.size().y * 0.5,
        );
        painter.galley(text_pos, Arc::clone(&section.text_galley), Color32::TRANSPARENT);
        if let Some(jump_galley) = &section.jump_galley {
            let jump_pos = pos2(
                body_rect.max.x - row_pad_x - jump_galley.size().x,
                body_rect.center().y - jump_galley.size().y * 0.5,
            );
            painter.galley(jump_pos, Arc::clone(jump_galley), Color32::TRANSPARENT);
            jump_rect = Some(Rect::from_min_size(jump_pos, jump_galley.size()));
            if hovered {
                let underline_y = jump_pos.y + jump_galley.size().y;
                painter.line_segment(
                    [
                        pos2(jump_pos.x, underline_y),
                        pos2(jump_pos.x + jump_galley.size().x, underline_y),
                    ],
                    Stroke::new(1.0, ctx.palette.accent),
                );
            }
        }
        if is_link_activated(&resp, body_rect, ctx) {
            outcome.jump_to_block = Some(block);
        }
    } else {
        ui.painter()
            .galley(body_rect.min, Arc::clone(&section.text_galley), Color32::TRANSPARENT);
    }

    #[cfg(test)]
    {
        probe.visible = true;
        probe.heading_rect = Some(heading_rect);
        probe.body_rect = Some(body_rect);
        probe.jump_rect = jump_rect;
        probe.link_block = section.link_block;
        probe.text = section.text_galley.text().to_owned();
        probe.row_count = section.text_galley.rows.len();
        probe.elided = section.text_galley.elided;
        probe.last_row_text = section
            .text_galley
            .rows
            .last()
            .map(|row| row.glyphs.iter().map(|glyph| glyph.chr).collect())
            .unwrap_or_default();
        probe.text_color = Some(section.text_color);
        probe.heading_color = Some(section.heading_color);
        probe.link_has_focus = link_has_focus;
    }
    #[cfg(not(test))]
    let _ = (jump_rect, link_has_focus);

    body_rect.max.y
}

fn two_line_elide_job(text: &str, max_width: f32, font: &FontId, color: Color32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::single_section(text.to_owned(), TextFormat::simple(font.clone(), color));
    job.wrap = egui::text::TextWrapping {
        max_width,
        max_rows: STARTED_WITH_MAX_ROWS,
        break_anywhere: false,
        overflow_character: Some('\u{2026}'),
    };
    job
}
