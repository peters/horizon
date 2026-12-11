//! Plan progress ticks, palette resolution, and open-sheet `PLAN` section
//! layout and painting for [`super::WhyStripState`].
//!
//! All text galleys and wrapping measurements are constructed inside layout
//! cache builds; the paint paths perform zero string formatting, parsing, or
//! repaint scheduling.

use std::sync::Arc;

use egui::{Color32, CornerRadius, FontId, Galley, Pos2, Rect, Stroke, StrokeKind, Vec2, pos2, vec2};
use horizon_conversation::{LaneMark, LaneState, LaneSummary, WhyQuestion, WhyQuestionKind};

use crate::theme::{self, ResolvedTheme};
use crate::typeface::{self, Weight};

use super::super::style;
use super::layout::{single_line_elide_job, wrapped_text_job};
use super::{MIN_CONTENT_WIDTH, SHEET_HEADING_GAP, WhyStripPalette};

pub(super) const TICK_WIDTH: f32 = 16.0;
pub(super) const TICK_MIN_WIDTH: f32 = 6.0;
pub(super) const TICK_HEIGHT: f32 = 5.0;
pub(super) const TICK_RADIUS: f32 = 2.5;
pub(super) const TICK_GAP: f32 = 3.0;
pub(super) const TICKS_MAX_WIDTH: f32 = 110.0;
pub(super) const TICK_UNMARKED_ALPHA: u8 = 107;

pub(super) const STRIP_RIGHT_ITEM_GAP: f32 = 8.0;
pub(super) const STRIP_WORD_TEXT_GAP: f32 = 8.0;
pub(super) const STRIP_QUOTE_MIN_SHARE: f32 = 0.40;
pub(super) const STRIP_MIN_RIGHT_TEXT_WIDTH: f32 = 32.0;

pub(super) const SHEET_TWO_COL_MIN_WIDTH: f32 = 700.0;
pub(super) const SHEET_COL_GAP: f32 = 30.0;
pub(super) const SHEET_LEFT_COL_WEIGHT: f32 = 1.0;
pub(super) const SHEET_RIGHT_COL_WEIGHT: f32 = 1.15;

const PLAN_HEADING: &str = "PLAN";
const PLAN_SUBLABEL: &str = "from the agent";
const PLAN_NOW_LABEL: &str = "NOW";
const PLAN_PILL_WORKING: &str = "working";
const PLAN_PILL_WAITING: &str = "waiting";

const PLAN_SUBLABEL_GAP: f32 = 8.0;
const PLAN_TITLE_GAP: f32 = 10.0;
const PLAN_TITLE_MIN_WIDTH: f32 = 24.0;
const PLAN_ROW_PAD_Y: f32 = 6.0;
const PLAN_ROW_PAD_X: f32 = 8.0;
const PLAN_ROW_GAP: f32 = 2.0;
const PLAN_ROW_RADIUS: f32 = 8.0;
const PLAN_CIRCLE_DIAMETER: f32 = 19.0;
const PLAN_CIRCLE_STROKE: f32 = 1.5;
const PLAN_CIRCLE_GAP: f32 = 9.0;
const PLAN_NOTE_GAP: f32 = 2.0;
const PLAN_PILL_PAD_X: f32 = 7.0;
const PLAN_PILL_PAD_Y: f32 = 3.0;
const PLAN_PILL_GAP: f32 = 8.0;
const PLAN_NOW_TOP_GAP: f32 = 10.0;
const PLAN_NOW_PAD_X: f32 = 11.0;
const PLAN_NOW_PAD_Y: f32 = 8.0;
const PLAN_NOW_RADIUS: f32 = 9.0;
const PLAN_NOW_LABEL_GAP: f32 = 8.0;

const NOW_ROW_FILL_TINT: f32 = 0.10;
const NOW_PILL_FILL_TINT: f32 = 0.28;
const DONE_CIRCLE_FILL_ALPHA: u8 = 51;
const LIGHT_WAITS_TEXT_DARKEN: f32 = 0.10;

/// Theme-derived colors for plan progress ticks, step marks, active-step fill,
/// status pill, and current-state box.
#[derive(Clone, Copy, Debug)]
pub struct PlanPalette {
    pub tick_done: Color32,
    pub tick_working: Color32,
    pub tick_waits: Color32,
    pub tick_unmarked: Color32,
    pub ring_done: Color32,
    pub circle_done_fill: Color32,
    pub ring_working: Color32,
    pub ring_waits: Color32,
    pub text_waits: Color32,
    pub ring_unmarked: Color32,
    pub now_row_fill: Color32,
    pub now_pill_fill: Color32,
    pub now_pill_text: Color32,
    pub now_box_border: Color32,
}

impl PlanPalette {
    /// Resolve plan colors from theme tokens and the base why-strip palette.
    #[must_use]
    pub fn resolve(base: &WhyStripPalette, resolved_theme: ResolvedTheme) -> Self {
        let green = theme::PALETTE_GREEN();
        let yellow = theme::PALETTE_YELLOW();
        let border_strong = theme::BORDER_STRONG();
        let now_row_fill = theme::blend(base.sheet_fill, base.accent, NOW_ROW_FILL_TINT);
        let now_pill_fill = theme::blend(now_row_fill, base.accent, NOW_PILL_FILL_TINT);
        let text_waits = match resolved_theme {
            ResolvedTheme::Dark => yellow,
            ResolvedTheme::Light => theme::blend(yellow, base.quote_text, LIGHT_WAITS_TEXT_DARKEN),
        };
        Self {
            tick_done: green,
            tick_working: base.accent,
            tick_waits: yellow,
            tick_unmarked: theme::alpha(base.dim_label, TICK_UNMARKED_ALPHA),
            ring_done: green,
            circle_done_fill: theme::alpha(green, DONE_CIRCLE_FILL_ALPHA),
            ring_working: base.accent,
            ring_waits: yellow,
            text_waits,
            ring_unmarked: border_strong,
            now_row_fill,
            now_pill_fill,
            now_pill_text: base.quote_text,
            now_box_border: border_strong,
        }
    }

    /// Tick segment fill color for a plan step mark.
    #[must_use]
    pub const fn tick_color(&self, mark: Option<LaneMark>) -> Color32 {
        match mark {
            Some(LaneMark::Done) => self.tick_done,
            Some(LaneMark::Working) => self.tick_working,
            Some(LaneMark::Waits) => self.tick_waits,
            None => self.tick_unmarked,
        }
    }
}

/// Sentence-case label for a lane state in the closed strip and sheet.
#[must_use]
pub const fn lane_state_word(state: LaneState) -> &'static str {
    match state {
        LaneState::Working => "Working",
        LaneState::NeedsYou => "Needs you",
        LaneState::Waits => "Waiting",
        LaneState::Parked => "Parked",
        LaneState::Done => "Done",
    }
}

/// Text color for a lane state word in the closed strip.
///
/// The sidebar state table (`app::sidebar::state_marks`) is private to the
/// sidebar module, so the strip uses `FG` for standard states and `ACCENT` for
/// `Needs you`.
#[must_use]
pub const fn lane_state_word_color(state: LaneState, palette: &WhyStripPalette) -> Color32 {
    match state {
        LaneState::NeedsYou => palette.accent,
        LaneState::Working | LaneState::Waits | LaneState::Parked | LaneState::Done => palette.quote_text,
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct TicksGeometry {
    pub seg_width: f32,
    pub seg_height: f32,
    pub gap: f32,
    pub total_width: f32,
}

pub(super) fn compute_ticks_geometry(step_count: usize, zoom: f32) -> Option<TicksGeometry> {
    if step_count == 0 {
        return None;
    }
    let count_f = u16::try_from(step_count).map_or(f32::from(u16::MAX), f32::from);
    let gap = TICK_GAP * zoom;
    let gaps_total = if step_count > 1 { gap * (count_f - 1.0) } else { 0.0 };
    let max_total = TICKS_MAX_WIDTH * zoom;
    let raw_seg_w = TICK_WIDTH * zoom;
    let seg_width = if raw_seg_w * count_f + gaps_total > max_total {
        ((max_total - gaps_total) / count_f).max(TICK_MIN_WIDTH * zoom)
    } else {
        raw_seg_w
    };
    Some(TicksGeometry {
        seg_width,
        seg_height: TICK_HEIGHT * zoom,
        gap,
        total_width: seg_width * count_f + gaps_total,
    })
}

/// Right-side strip content selected for a session with a lane summary.
pub(super) enum StripLaneStatus<'a> {
    /// Live permission prompt (or question on a non-fresh lane): "Asked you «…»".
    Asked(&'a WhyQuestion),
    /// Fresh lane state word and optional `now_text()`.
    Fresh { state: LaneState, text: Option<&'a str> },
    /// Non-fresh lane with no open question: ticks and count only.
    TicksOnly,
}

pub(super) fn select_strip_lane_status<'a>(
    lane: &'a LaneSummary,
    asked: Option<&'a WhyQuestion>,
) -> StripLaneStatus<'a> {
    if let Some(question) = asked
        && question.kind == WhyQuestionKind::PermissionPrompt
    {
        return StripLaneStatus::Asked(question);
    }
    if lane.fresh {
        return StripLaneStatus::Fresh {
            state: lane.state,
            text: lane.now_text(),
        };
    }
    if let Some(question) = asked {
        return StripLaneStatus::Asked(question);
    }
    StripLaneStatus::TicksOnly
}

pub(super) struct CachedStripLaneRight {
    pub tick_marks: Vec<Option<LaneMark>>,
    pub ticks_geom: Option<TicksGeometry>,
    pub count_galley: Option<Arc<Galley>>,
    pub word_galley: Option<Arc<Galley>>,
    pub text_galley: Option<Arc<Galley>>,
    pub total_width: f32,
    #[cfg(test)]
    pub word_color: Option<Color32>,
}

pub(super) struct CachedPlanStep {
    pub mark: Option<LaneMark>,
    pub is_now: bool,
    pub number_galley: Option<Arc<Galley>>,
    pub text_galley: Arc<Galley>,
    pub note_galley: Option<Arc<Galley>>,
    pub pill_galley: Option<Arc<Galley>>,
    pub pill_size: Vec2,
    pub row_height: f32,
}

pub(super) struct CachedPlanNowRow {
    pub label_galley: Arc<Galley>,
    pub text_galley: Arc<Galley>,
    pub box_height: f32,
}

pub(super) struct CachedPlanSection {
    pub width: f32,
    pub heading_galley: Arc<Galley>,
    pub sublabel_galley: Arc<Galley>,
    pub title_galley: Option<Arc<Galley>>,
    pub heading_height: f32,
    pub steps: Vec<CachedPlanStep>,
    pub now_row: Option<CachedPlanNowRow>,
    pub total_height: f32,
}

pub(super) struct PlanLayoutBuildParams<'a> {
    pub painter: &'a egui::Painter,
    pub lane: &'a LaneSummary,
    pub width: f32,
    pub zoom: f32,
    pub palette: &'a WhyStripPalette,
    pub resolved_theme: ResolvedTheme,
}

struct PlanStepFonts<'a> {
    step: &'a FontId,
    note: &'a FontId,
    circle: &'a FontId,
    pill: &'a FontId,
}

/// Build cached galleys and row heights for the open-sheet `PLAN` section.
pub(super) fn build_plan_section(p: &PlanLayoutBuildParams<'_>) -> CachedPlanSection {
    let zoom = p.zoom;
    let plan_palette = PlanPalette::resolve(p.palette, p.resolved_theme);
    let heading_font = FontId::monospace((10.5 * zoom).max(8.5));
    let sublabel_font = FontId::proportional((12.0 * zoom).max(8.5));
    let step_font = FontId::proportional((13.5 * zoom).max(9.5));
    let note_font = FontId::proportional((12.5 * zoom).max(9.0));
    let circle_font = FontId::monospace((10.5 * zoom).max(8.5));
    let pill_font = FontId::monospace((10.5 * zoom).max(8.5));
    let now_text_font = FontId::proportional((13.0 * zoom).max(9.0));

    let heading_galley = p
        .painter
        .layout_no_wrap(PLAN_HEADING.to_owned(), heading_font.clone(), p.palette.dim_label);
    let sublabel_galley =
        p.painter
            .layout_no_wrap(PLAN_SUBLABEL.to_owned(), sublabel_font.clone(), p.palette.dim_label);

    let title_avail =
        p.width - heading_galley.size().x - PLAN_SUBLABEL_GAP * zoom - sublabel_galley.size().x - PLAN_TITLE_GAP * zoom;
    let title_galley = p.lane.title.as_deref().and_then(|title| {
        (title_avail >= PLAN_TITLE_MIN_WIDTH * zoom).then(|| {
            p.painter.layout_job(single_line_elide_job(
                title,
                title_avail,
                &sublabel_font,
                p.palette.soft_text,
            ))
        })
    });
    let heading_height = heading_galley
        .size()
        .y
        .max(sublabel_galley.size().y)
        .max(title_galley.as_ref().map_or(0.0, |g| g.size().y));

    let fonts = PlanStepFonts {
        step: &step_font,
        note: &note_font,
        circle: &circle_font,
        pill: &pill_font,
    };
    let steps = build_plan_steps(p, &plan_palette, &fonts);
    let now_row = p
        .lane
        .fresh
        .then(|| build_plan_now_row(p, &heading_font, &now_text_font));

    let heading_gap = SHEET_HEADING_GAP * zoom;
    let row_gap = PLAN_ROW_GAP * zoom;
    let mut total_height = heading_height;
    if !steps.is_empty() {
        total_height += heading_gap;
        for (idx, step) in steps.iter().enumerate() {
            if idx > 0 {
                total_height += row_gap;
            }
            total_height += step.row_height;
        }
    }
    if let Some(now) = &now_row {
        total_height += if steps.is_empty() {
            heading_gap
        } else {
            PLAN_NOW_TOP_GAP * zoom
        };
        total_height += now.box_height;
    }

    CachedPlanSection {
        width: p.width,
        heading_galley,
        sublabel_galley,
        title_galley,
        heading_height,
        steps,
        now_row,
        total_height,
    }
}

fn build_plan_steps(
    p: &PlanLayoutBuildParams<'_>,
    plan_palette: &PlanPalette,
    fonts: &PlanStepFonts<'_>,
) -> Vec<CachedPlanStep> {
    let zoom = p.zoom;
    let pad_x = PLAN_ROW_PAD_X * zoom;
    let pad_y = PLAN_ROW_PAD_Y * zoom;
    let circle_d = PLAN_CIRCLE_DIAMETER * zoom;
    let circle_gap = PLAN_CIRCLE_GAP * zoom;
    let note_gap = PLAN_NOTE_GAP * zoom;
    let pill_pad_x = PLAN_PILL_PAD_X * zoom;
    let pill_pad_y = PLAN_PILL_PAD_Y * zoom;
    let pill_gap = PLAN_PILL_GAP * zoom;

    let now_step_idx = p.lane.now_step();
    let mut out = Vec::with_capacity(p.lane.steps.len());
    for (idx, step) in p.lane.steps.iter().enumerate() {
        let is_now = now_step_idx == Some(idx);
        let pill_word = is_now.then_some(step.mark).flatten().and_then(|mark| match mark {
            LaneMark::Working => Some(PLAN_PILL_WORKING),
            LaneMark::Waits => Some(PLAN_PILL_WAITING),
            LaneMark::Done => None,
        });
        let pill_galley = pill_word.map(|word| {
            p.painter
                .layout_no_wrap(word.to_owned(), fonts.pill.clone(), plan_palette.now_pill_text)
        });
        let pill_size = pill_galley.as_ref().map_or(Vec2::ZERO, |g| {
            vec2(g.size().x + pill_pad_x * 2.0, g.size().y + pill_pad_y * 2.0)
        });

        let number_color = match step.mark {
            Some(LaneMark::Done) => None,
            Some(LaneMark::Working) => Some(plan_palette.ring_working),
            Some(LaneMark::Waits) => Some(plan_palette.text_waits),
            None => Some(p.palette.dim_label),
        };
        let number_galley = number_color.map(|color| {
            p.painter
                .layout_no_wrap(format!("{}", idx + 1), fonts.circle.clone(), color)
        });

        let mut text_max_w = p.width - pad_x * 2.0 - circle_d - circle_gap;
        if pill_galley.is_some() {
            text_max_w -= pill_size.x + pill_gap;
        }
        let text_max_w = text_max_w.max(MIN_CONTENT_WIDTH);

        let mut step_job = egui::text::LayoutJob::single_section(
            step.text.clone(),
            typeface::format(fonts.step, p.palette.quote_text, Weight::Semibold),
        );
        step_job.wrap.max_width = text_max_w;
        let text_galley = p.painter.layout_job(step_job);

        let note_galley = step.note.as_deref().map(|note| {
            p.painter
                .layout_job(wrapped_text_job(note, text_max_w, fonts.note, p.palette.soft_text))
        });
        let text_block_h = text_galley.size().y + note_galley.as_ref().map_or(0.0, |n| note_gap + n.size().y);
        let row_height = circle_d.max(text_block_h).max(pill_size.y) + pad_y * 2.0;

        out.push(CachedPlanStep {
            mark: step.mark,
            is_now,
            number_galley,
            text_galley,
            note_galley,
            pill_galley,
            pill_size,
            row_height,
        });
    }
    out
}

fn build_plan_now_row(
    p: &PlanLayoutBuildParams<'_>,
    heading_font: &FontId,
    now_text_font: &FontId,
) -> CachedPlanNowRow {
    let zoom = p.zoom;
    let pad_x = PLAN_NOW_PAD_X * zoom;
    let pad_y = PLAN_NOW_PAD_Y * zoom;
    let label_gap = PLAN_NOW_LABEL_GAP * zoom;

    let label_galley = p
        .painter
        .layout_no_wrap(PLAN_NOW_LABEL.to_owned(), heading_font.clone(), p.palette.dim_label);
    let state_word = lane_state_word(p.lane.state);
    let now_str = p
        .lane
        .now_text()
        .map_or_else(|| state_word.to_owned(), |text| format!("{state_word}: {text}"));
    let text_max_w = (p.width - pad_x * 2.0 - label_galley.size().x - label_gap).max(MIN_CONTENT_WIDTH);
    let text_galley = p.painter.layout_job(wrapped_text_job(
        &now_str,
        text_max_w,
        now_text_font,
        p.palette.quote_text,
    ));
    let box_height = label_galley.size().y.max(text_galley.size().y) + pad_y * 2.0;

    CachedPlanNowRow {
        label_galley,
        text_galley,
        box_height,
    }
}

#[cfg(test)]
#[derive(Clone, Debug)]
pub struct PlanStepPaintProbe {
    pub rect: Rect,
    pub mark: Option<LaneMark>,
    pub is_now: bool,
    pub pill_word: Option<String>,
    pub text_rows: usize,
    pub has_note: bool,
    pub drew_checkmark: bool,
}

#[cfg(test)]
#[derive(Default)]
pub struct PlanSheetPaintProbe {
    pub section_rect: Option<Rect>,
    pub title_rect: Option<Rect>,
    pub title_elided: bool,
    pub step_rows: Vec<PlanStepPaintProbe>,
    pub now_box_rect: Option<Rect>,
    pub now_text: Option<String>,
}

/// Paint the cached `PLAN` section at `origin`. Registers no interactive
/// widgets so sheet keyboard tab order stays unchanged.
pub(super) fn paint_plan_section(
    painter: &egui::Painter,
    plan: &CachedPlanSection,
    origin: Pos2,
    zoom: f32,
    plan_palette: &PlanPalette,
    #[cfg(test)] probe: &mut PlanSheetPaintProbe,
) -> f32 {
    let heading_gap = SHEET_HEADING_GAP * zoom;
    let mut y = origin.y;

    let heading_y = y + (plan.heading_height - plan.heading_galley.size().y) * 0.5;
    painter.galley(
        pos2(origin.x, heading_y),
        Arc::clone(&plan.heading_galley),
        Color32::TRANSPARENT,
    );

    let sub_x = origin.x + plan.heading_galley.size().x + PLAN_SUBLABEL_GAP * zoom;
    let sub_y = y + (plan.heading_height - plan.sublabel_galley.size().y) * 0.5;
    painter.galley(
        pos2(sub_x, sub_y),
        Arc::clone(&plan.sublabel_galley),
        Color32::TRANSPARENT,
    );

    if let Some(title) = &plan.title_galley {
        let min_title_x = sub_x + plan.sublabel_galley.size().x + PLAN_TITLE_GAP * zoom;
        let title_x = (origin.x + plan.width - title.size().x).max(min_title_x);
        let title_y = y + (plan.heading_height - title.size().y) * 0.5;
        let title_clip = Rect::from_min_max(
            pos2(min_title_x, y),
            pos2(origin.x + plan.width, y + plan.heading_height),
        );
        if title_clip.width() > 1.0 {
            painter
                .with_clip_rect(painter.clip_rect().intersect(title_clip))
                .galley(pos2(title_x, title_y), Arc::clone(title), Color32::TRANSPARENT);
            #[cfg(test)]
            {
                probe.title_rect = Some(Rect::from_min_size(
                    pos2(title_x, title_y),
                    vec2(title.size().x.min(title_clip.width()), title.size().y),
                ));
                probe.title_elided = title.elided;
            }
        }
    }
    y += plan.heading_height;

    if !plan.steps.is_empty() {
        y += heading_gap;
        y = paint_plan_steps(
            painter,
            plan,
            origin.x,
            y,
            zoom,
            plan_palette,
            #[cfg(test)]
            probe,
        );
    }

    if let Some(now_row) = &plan.now_row {
        y += if plan.steps.is_empty() {
            heading_gap
        } else {
            PLAN_NOW_TOP_GAP * zoom
        };
        y = paint_plan_now_row(
            painter,
            now_row,
            pos2(origin.x, y),
            plan.width,
            zoom,
            plan_palette,
            #[cfg(test)]
            probe,
        );
    }

    #[cfg(test)]
    {
        probe.section_rect = Some(Rect::from_min_size(origin, vec2(plan.width, plan.total_height)));
    }
    y
}

fn paint_plan_steps(
    painter: &egui::Painter,
    plan: &CachedPlanSection,
    x: f32,
    mut y: f32,
    zoom: f32,
    plan_palette: &PlanPalette,
    #[cfg(test)] probe: &mut PlanSheetPaintProbe,
) -> f32 {
    let pad_x = PLAN_ROW_PAD_X * zoom;
    let pad_y = PLAN_ROW_PAD_Y * zoom;
    let row_gap = PLAN_ROW_GAP * zoom;
    let row_radius = CornerRadius::same(style::scale_u8(PLAN_ROW_RADIUS, zoom));
    let circle_d = PLAN_CIRCLE_DIAMETER * zoom;
    let circle_r = circle_d * 0.5;
    let circle_stroke = (PLAN_CIRCLE_STROKE * zoom).max(1.0);
    let circle_gap = PLAN_CIRCLE_GAP * zoom;
    let note_gap = PLAN_NOTE_GAP * zoom;

    for (idx, step) in plan.steps.iter().enumerate() {
        if idx > 0 {
            y += row_gap;
        }
        let row_rect = Rect::from_min_size(pos2(x, y), vec2(plan.width, step.row_height));
        if step.is_now {
            painter.rect_filled(row_rect, row_radius, plan_palette.now_row_fill);
        }

        let center = pos2(row_rect.min.x + pad_x + circle_r, row_rect.min.y + pad_y + circle_r);
        let drew_checkmark = paint_step_circle(painter, center, circle_r, circle_stroke, step, plan_palette);

        let text_x = row_rect.min.x + pad_x + circle_d + circle_gap;
        let first_line_h = step
            .text_galley
            .rows
            .first()
            .map_or(step.text_galley.size().y, |row| row.size.y);
        let text_y = row_rect.min.y + pad_y + ((circle_d - first_line_h) * 0.5).max(0.0);
        painter.galley(
            pos2(text_x, text_y),
            Arc::clone(&step.text_galley),
            Color32::TRANSPARENT,
        );

        if let Some(note) = &step.note_galley {
            let note_y = text_y + step.text_galley.size().y + note_gap;
            painter.galley(pos2(text_x, note_y), Arc::clone(note), Color32::TRANSPARENT);
        }

        if let Some(pill) = &step.pill_galley {
            let pill_x = row_rect.max.x - pad_x - step.pill_size.x;
            let pill_y = row_rect.min.y + pad_y + ((circle_d - step.pill_size.y) * 0.5).max(0.0);
            let pill_rect = Rect::from_min_size(pos2(pill_x, pill_y), step.pill_size);
            let pill_radius = CornerRadius::same(style::scale_u8(step.pill_size.y * 0.5, 1.0));
            painter.rect_filled(pill_rect, pill_radius, plan_palette.now_pill_fill);
            let pill_text_pos = pos2(
                pill_rect.center().x - pill.size().x * 0.5,
                pill_rect.center().y - pill.size().y * 0.5,
            );
            painter.galley(pill_text_pos, Arc::clone(pill), Color32::TRANSPARENT);
        }

        #[cfg(test)]
        probe.step_rows.push(PlanStepPaintProbe {
            rect: row_rect,
            mark: step.mark,
            is_now: step.is_now,
            pill_word: step.pill_galley.as_ref().map(|g| g.text().to_owned()),
            text_rows: step.text_galley.rows.len(),
            has_note: step.note_galley.is_some(),
            drew_checkmark,
        });
        #[cfg(not(test))]
        let _ = drew_checkmark;

        y = row_rect.max.y;
    }
    y
}

fn paint_step_circle(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    stroke_w: f32,
    step: &CachedPlanStep,
    plan_palette: &PlanPalette,
) -> bool {
    match step.mark {
        Some(LaneMark::Done) => {
            painter.circle_filled(center, radius, plan_palette.circle_done_fill);
            painter.circle_stroke(center, radius, Stroke::new(stroke_w, plan_palette.ring_done));
            let check_stroke = Stroke::new((stroke_w * 1.05).max(1.2), plan_palette.ring_done);
            let p0 = pos2(center.x - radius * 0.40, center.y + radius * 0.04);
            let p1 = pos2(center.x - radius * 0.08, center.y + radius * 0.36);
            let p2 = pos2(center.x + radius * 0.42, center.y - radius * 0.34);
            painter.line_segment([p0, p1], check_stroke);
            painter.line_segment([p1, p2], check_stroke);
            true
        }
        Some(LaneMark::Working) => {
            painter.circle_stroke(center, radius, Stroke::new(stroke_w, plan_palette.ring_working));
            paint_centered_galley(painter, center, step.number_galley.as_ref());
            false
        }
        Some(LaneMark::Waits) => {
            painter.circle_stroke(center, radius, Stroke::new(stroke_w, plan_palette.ring_waits));
            paint_centered_galley(painter, center, step.number_galley.as_ref());
            false
        }
        None => {
            painter.circle_stroke(center, radius, Stroke::new(stroke_w, plan_palette.ring_unmarked));
            paint_centered_galley(painter, center, step.number_galley.as_ref());
            false
        }
    }
}

fn paint_centered_galley(painter: &egui::Painter, center: Pos2, galley: Option<&Arc<Galley>>) {
    if let Some(g) = galley {
        painter.galley(
            pos2(center.x - g.size().x * 0.5, center.y - g.size().y * 0.5),
            Arc::clone(g),
            Color32::TRANSPARENT,
        );
    }
}

fn paint_plan_now_row(
    painter: &egui::Painter,
    now_row: &CachedPlanNowRow,
    origin: Pos2,
    width: f32,
    zoom: f32,
    plan_palette: &PlanPalette,
    #[cfg(test)] probe: &mut PlanSheetPaintProbe,
) -> f32 {
    let pad_x = PLAN_NOW_PAD_X * zoom;
    let pad_y = PLAN_NOW_PAD_Y * zoom;
    let label_gap = PLAN_NOW_LABEL_GAP * zoom;
    let radius = CornerRadius::same(style::scale_u8(PLAN_NOW_RADIUS, zoom));

    let box_rect = Rect::from_min_size(origin, vec2(width, now_row.box_height));
    painter.rect_stroke(
        box_rect,
        radius,
        Stroke::new(1.0, plan_palette.now_box_border),
        StrokeKind::Inside,
    );

    let first_line_h = now_row
        .text_galley
        .rows
        .first()
        .map_or(now_row.text_galley.size().y, |row| row.size.y);
    let label_y = box_rect.min.y + pad_y + ((first_line_h - now_row.label_galley.size().y) * 0.5).max(0.0);
    let label_x = box_rect.min.x + pad_x;
    painter.galley(
        pos2(label_x, label_y),
        Arc::clone(&now_row.label_galley),
        Color32::TRANSPARENT,
    );

    let text_x = label_x + now_row.label_galley.size().x + label_gap;
    let text_y = box_rect.min.y + pad_y;
    painter.galley(
        pos2(text_x, text_y),
        Arc::clone(&now_row.text_galley),
        Color32::TRANSPARENT,
    );

    #[cfg(test)]
    {
        probe.now_box_rect = Some(box_rect);
        probe.now_text = Some(now_row.text_galley.text().to_owned());
    }

    box_rect.max.y
}
