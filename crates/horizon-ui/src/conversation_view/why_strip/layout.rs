//! Cached text layout for the why strip and its expandable sheet (C7).

use std::sync::Arc;

use egui::{Color32, FontId, Galley, TextFormat, Ui, Vec2, vec2};
use horizon_conversation::{BlockId, LaneSummary, WhyAsk, WhyQuestion, WhySummary};

use crate::theme::ResolvedTheme;
use crate::typeface::{self, Weight};

use super::super::style::ConversationMetrics;
use super::plan::{
    CachedPlanSection, CachedStripLaneRight, PlanLayoutBuildParams, SHEET_COL_GAP, SHEET_LEFT_COL_WEIGHT,
    SHEET_RIGHT_COL_WEIGHT, SHEET_TWO_COL_MIN_WIDTH, STRIP_MIN_RIGHT_TEXT_WIDTH, STRIP_QUOTE_MIN_SHARE,
    STRIP_RIGHT_ITEM_GAP, STRIP_WORD_TEXT_GAP, StripLaneStatus, build_plan_section, compute_ticks_geometry,
    lane_state_word_color, select_strip_lane_status,
};
use super::started_with::{
    CachedStartedWithSection, GoalFingerprint, StartedWithBuildParams, build_started_with_section,
};
use super::{
    EDGE_BAR_WIDTH, LABEL_ASKED_YOU, LABEL_EARLIER, LABEL_GO_TO_MESSAGE, LABEL_JUMP, LABEL_WHY, MIN_CONTENT_WIDTH,
    SHEET_HEADING_GAP, SHEET_JUMP_GAP, SHEET_PAD_X, SHEET_PAD_Y, SHEET_QUOTE_PAD_X, SHEET_QUOTE_PAD_Y, SHEET_ROW_GAP,
    SHEET_ROW_PAD_X, SHEET_ROW_PAD_Y, SHEET_SECTION_GAP, STRIP_CHEVRON_BOX, STRIP_CHEVRON_GAP, STRIP_MIDDLE_GAP,
    STRIP_PAD_X, STRIP_WHY_GAP, StripEdgeKind, WhyStripPalette, effective_asked,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct StripLayoutKey {
    pub doc_revision: u64,
    pub stream_epoch: u64,
    pub edge_kind: StripEdgeKind,
    pub width_bits: u32,
    pub zoom_bits: u32,
    pub ppp_bits: u32,
    pub theme: ResolvedTheme,
    pub atlas_epoch: u64,
}

pub(super) struct StripLayoutCache {
    pub key: StripLayoutKey,
    pub summary: Arc<WhySummary>,
    pub why_galley: Arc<Galley>,
    pub left_galley: Arc<Galley>,
    pub left_x_offset: f32,
    pub left_max_width: f32,
    pub asked_galley: Option<Arc<Galley>>,
    pub lane_right: Option<CachedStripLaneRight>,
    pub right_max_width: f32,
    pub chevron_x_offset: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SheetLayoutKey {
    pub doc_revision: u64,
    pub stream_epoch: u64,
    pub width_bits: u32,
    pub zoom_bits: u32,
    pub ppp_bits: u32,
    pub theme: ResolvedTheme,
    pub atlas_epoch: u64,
    pub loaded_mask: u16,
    pub goal_fingerprint: GoalFingerprint,
}

pub(super) struct CachedEarlierRow {
    pub block: BlockId,
    pub loaded: bool,
    pub text_galley: Arc<Galley>,
    pub jump_galley: Option<Arc<Galley>>,
    pub row_height: f32,
}

pub(super) struct SheetLayoutCache {
    pub key: SheetLayoutKey,
    pub summary: Arc<WhySummary>,
    pub content_width: f32,
    pub why_col_width: f32,
    pub two_columns: bool,
    pub started_with_section: Option<CachedStartedWithSection>,
    pub why_heading: Arc<Galley>,
    pub quote_galley: Arc<Galley>,
    pub quote_box_size: Vec2,
    pub answers_galley: Option<Arc<Galley>>,
    pub go_to_message_galley: Option<Arc<Galley>>,
    pub newest_block: BlockId,
    pub newest_loaded: bool,
    pub earlier_heading: Option<Arc<Galley>>,
    pub earlier_rows: Vec<CachedEarlierRow>,
    pub plan_section: Option<CachedPlanSection>,
    pub content_height: f32,
}

pub(super) struct StripLayoutParams<'a> {
    pub strip_width: f32,
    pub summary: &'a Arc<WhySummary>,
    pub doc_revision: u64,
    pub stream_epoch: u64,
    pub agent_active: bool,
    pub edge_kind: StripEdgeKind,
    pub palette: &'a WhyStripPalette,
    pub zoom: f32,
    pub resolved_theme: ResolvedTheme,
    pub atlas_epoch: u64,
}

pub(super) struct SheetLayoutParams<'a> {
    pub sheet_width: f32,
    pub summary: &'a Arc<WhySummary>,
    pub sanitized_goal: &'a str,
    pub goal_fingerprint: GoalFingerprint,
    pub doc_revision: u64,
    pub stream_epoch: u64,
    pub loaded_mask: u16,
    pub palette: &'a WhyStripPalette,
    pub zoom: f32,
    pub resolved_theme: ResolvedTheme,
    pub atlas_epoch: u64,
}

pub(super) fn strip_layout_key(ui: &Ui, p: &StripLayoutParams<'_>) -> StripLayoutKey {
    let ppp = ui.ctx().pixels_per_point();
    StripLayoutKey {
        doc_revision: p.doc_revision,
        stream_epoch: p.stream_epoch,
        edge_kind: p.edge_kind,
        width_bits: (p.strip_width * ppp).round().to_bits(),
        zoom_bits: p.zoom.to_bits(),
        ppp_bits: ppp.to_bits(),
        theme: p.resolved_theme,
        atlas_epoch: p.atlas_epoch,
    }
}

pub(super) fn build_strip_layout(ui: &Ui, key: StripLayoutKey, p: &StripLayoutParams<'_>) -> StripLayoutCache {
    let painter = ui.painter();
    let zoom = p.zoom;
    let edge_w = (EDGE_BAR_WIDTH * zoom).max(2.0);
    let pad_x = STRIP_PAD_X * zoom;
    let chevron_box = STRIP_CHEVRON_BOX * zoom;
    let chevron_gap = STRIP_CHEVRON_GAP * zoom;
    let chevron_x_offset = (p.strip_width - pad_x - chevron_box).max(edge_w);

    let why_font = FontId::monospace((10.5 * zoom).max(8.5));
    let why_galley = painter.layout_no_wrap(LABEL_WHY.to_owned(), why_font, p.palette.dim_label);
    let left_x_offset = edge_w + pad_x + why_galley.size().x + STRIP_WHY_GAP * zoom;
    let middle_width = (chevron_x_offset - chevron_gap - left_x_offset).max(0.0);

    let text_font = FontId::proportional((13.0 * zoom).max(9.0));
    let asked_font = FontId::proportional((12.5 * zoom).max(9.0));
    let newest = p.summary.newest();
    let asked = effective_asked(p.summary, p.agent_active);

    let middle = StripMiddleInputs {
        middle_width,
        newest,
        asked,
        text_font: &text_font,
        asked_font: &asked_font,
    };

    let (left_max_width, right_max_width, asked_galley, lane_right) = if let Some(lane) = p.summary.lane.as_ref() {
        let (left_w, right_w, cached_lane) = build_strip_lane_right(painter, p, &middle, lane);
        (left_w, right_w, None, Some(cached_lane))
    } else {
        let (left_w, right_w) = split_middle_widths(painter, p, &middle);
        let asked_galley = asked.and_then(|question| {
            (right_w >= 24.0 * zoom)
                .then(|| painter.layout_job(asked_you_job(question, right_w, &asked_font, &asked_font, p.palette)))
        });
        (left_w, right_w, asked_galley, None)
    };

    let left_galley = newest.map_or_else(
        || painter.layout_no_wrap(String::new(), text_font.clone(), p.palette.quote_text),
        |ask| painter.layout_job(left_quote_job(ask, left_max_width.max(1.0), &text_font, p.palette)),
    );

    StripLayoutCache {
        key,
        summary: Arc::clone(p.summary),
        why_galley,
        left_galley,
        left_x_offset,
        left_max_width,
        asked_galley,
        lane_right,
        right_max_width,
        chevron_x_offset,
    }
}

struct StripMiddleInputs<'a> {
    middle_width: f32,
    newest: Option<&'a WhyAsk>,
    asked: Option<&'a WhyQuestion>,
    text_font: &'a FontId,
    asked_font: &'a FontId,
}

fn split_middle_widths(
    painter: &egui::Painter,
    params: &StripLayoutParams<'_>,
    middle: &StripMiddleInputs<'_>,
) -> (f32, f32) {
    let zoom = params.zoom;
    let Some(question) = middle.asked.filter(|_| middle.middle_width > 56.0 * zoom) else {
        return (middle.middle_width, 0.0);
    };
    let usable = (middle.middle_width - STRIP_MIDDLE_GAP * zoom).max(0.0);
    let left_natural = middle.newest.map_or(0.0, |ask| {
        measure_single_line_width(
            painter,
            &left_quote_job(ask, f32::INFINITY, middle.text_font, params.palette),
        )
    });
    let right_natural = measure_single_line_width(
        painter,
        &asked_you_job(
            question,
            f32::INFINITY,
            middle.asked_font,
            middle.asked_font,
            params.palette,
        ),
    );
    let right_cap = usable * 0.46;
    let left_want = left_natural.min(usable);
    let right_w = if left_want + right_cap <= usable {
        right_natural.min(usable - left_want)
    } else {
        right_natural.min(right_cap)
    };
    ((usable - right_w).max(0.0), right_w)
}

struct StripLaneRightMeasures {
    middle_width: f32,
    zoom: f32,
    left_natural: f32,
    ticks_width: f32,
    count_width: f32,
    word_width: f32,
    text_natural: f32,
}

struct StripLaneRightPlan {
    show_ticks: bool,
    show_count: bool,
    show_word: bool,
    text_width: f32,
    right_total: f32,
    left_max_width: f32,
}

/// Allocate middle strip width between the left quote and right-side lane
/// items. The quote keeps at least 40 % of `middle_width` (or its full natural
/// width when shorter). When space runs short, items drop strictly in order:
/// text, then count, then state word, then ticks.
fn split_lane_middle_widths(m: &StripLaneRightMeasures) -> StripLaneRightPlan {
    let middle_gap = STRIP_MIDDLE_GAP * m.zoom;
    let item_gap = STRIP_RIGHT_ITEM_GAP * m.zoom;
    let word_text_gap = STRIP_WORD_TEXT_GAP * m.zoom;
    let min_text = STRIP_MIN_RIGHT_TEXT_WIDTH * m.zoom;

    let quote_min = m.middle_width * STRIP_QUOTE_MIN_SHARE;
    let left_floor = m.left_natural.min(quote_min);
    let right_budget = (m.middle_width - left_floor - middle_gap).max(0.0);

    let has_ticks = m.ticks_width > 0.0;
    let has_count = m.count_width > 0.0;
    let has_word = m.word_width > 0.0;
    let has_text = has_word && m.text_natural > 0.0;

    let fixed_width = |ticks: bool, count: bool, word: bool| -> f32 {
        let mut total = 0.0_f32;
        let mut any = false;
        for (present, w) in [(ticks, m.ticks_width), (count, m.count_width), (word, m.word_width)] {
            if present {
                if any {
                    total += item_gap;
                }
                total += w;
                any = true;
            }
        }
        total
    };

    let fixed_all = fixed_width(has_ticks, has_count, has_word);
    if has_text {
        let gap_before_text = if fixed_all > 0.0 { word_text_gap } else { 0.0 };
        let max_text = right_budget - fixed_all - gap_before_text;
        let min_needed = min_text.min(m.text_natural);
        if max_text >= min_needed && max_text > 0.0 {
            let flex_pool = (m.middle_width - middle_gap - fixed_all - gap_before_text).max(0.0);
            let target_left = (flex_pool * (1.7 / 2.7)).max(quote_min);
            let desired_left = m.left_natural.min(target_left);
            let avail_text = (flex_pool - desired_left).clamp(min_needed, max_text);
            let text_width = m.text_natural.min(avail_text);
            let right_total = fixed_all + gap_before_text + text_width;
            let left_max_width = (m.middle_width - right_total - middle_gap).max(0.0);
            return StripLaneRightPlan {
                show_ticks: has_ticks,
                show_count: has_count,
                show_word: has_word,
                text_width,
                right_total,
                left_max_width,
            };
        }
    }

    for (show_ticks, show_count, show_word) in [
        (has_ticks, has_count, has_word),
        (has_ticks, false, has_word),
        (has_ticks, false, false),
    ] {
        let right_total = fixed_width(show_ticks, show_count, show_word);
        if right_total > 0.0 && right_total <= right_budget {
            let left_max_width = (m.middle_width - right_total - middle_gap).max(0.0);
            return StripLaneRightPlan {
                show_ticks,
                show_count,
                show_word,
                text_width: 0.0,
                right_total,
                left_max_width,
            };
        }
    }

    StripLaneRightPlan {
        show_ticks: false,
        show_count: false,
        show_word: false,
        text_width: 0.0,
        right_total: 0.0,
        left_max_width: m.middle_width,
    }
}

fn build_strip_lane_right(
    painter: &egui::Painter,
    params: &StripLayoutParams<'_>,
    middle: &StripMiddleInputs<'_>,
    lane: &LaneSummary,
) -> (f32, f32, CachedStripLaneRight) {
    let zoom = params.zoom;
    let left_natural = middle.newest.map_or(0.0, |ask| {
        measure_single_line_width(
            painter,
            &left_quote_job(ask, f32::INFINITY, middle.text_font, params.palette),
        )
    });

    let ticks_geom = compute_ticks_geometry(lane.step_count(), zoom);
    let ticks_width = ticks_geom.map_or(0.0, |g| g.total_width);
    let count_galley_raw = (lane.step_count() > 0).then(|| {
        let font = FontId::monospace((11.5 * zoom).max(8.5));
        let label = format!("{} of {}", lane.done_count(), lane.step_count());
        painter.layout_no_wrap(label, font, params.palette.dim_label)
    });
    let count_width = count_galley_raw.as_ref().map_or(0.0, |g| g.size().x);

    let (word_galley_raw, word_color, status_text_owned) = match select_strip_lane_status(lane, middle.asked) {
        StripLaneStatus::Asked(question) => {
            let color = params.palette.accent;
            let word = layout_semibold(painter, LABEL_ASKED_YOU, middle.asked_font, color);
            (Some(word), Some(color), Some(format!("«{}»", question.text)))
        }
        StripLaneStatus::Fresh { state, text } => {
            let color = lane_state_word_color(state, params.palette);
            let word = layout_semibold(painter, state.word(), middle.asked_font, color);
            (Some(word), Some(color), text.map(str::to_owned))
        }
        StripLaneStatus::TicksOnly => (None, None, None),
    };
    let word_width = word_galley_raw.as_ref().map_or(0.0, |g| g.size().x);
    let text_natural = status_text_owned.as_deref().map_or(0.0, |text| {
        painter
            .layout_no_wrap(text.to_owned(), middle.asked_font.clone(), params.palette.soft_text)
            .size()
            .x
    });

    let plan = split_lane_middle_widths(&StripLaneRightMeasures {
        middle_width: middle.middle_width,
        zoom,
        left_natural,
        ticks_width,
        count_width,
        word_width,
        text_natural,
    });

    let tick_marks = if plan.show_ticks {
        lane.steps.iter().map(|step| step.mark).collect()
    } else {
        Vec::new()
    };
    let text_galley = if plan.text_width > 0.0 {
        status_text_owned.as_deref().map(|text| {
            painter.layout_job(single_line_elide_job(
                text,
                plan.text_width,
                middle.asked_font,
                params.palette.soft_text,
            ))
        })
    } else {
        None
    };

    #[cfg(not(test))]
    let _ = word_color;

    let cached = CachedStripLaneRight {
        tick_marks,
        ticks_geom: plan.show_ticks.then_some(ticks_geom).flatten(),
        count_galley: plan.show_count.then_some(count_galley_raw).flatten(),
        word_galley: plan.show_word.then_some(word_galley_raw).flatten(),
        text_galley,
        total_width: plan.right_total,
        #[cfg(test)]
        word_color: plan.show_word.then_some(word_color).flatten(),
    };
    (plan.left_max_width, plan.right_total, cached)
}

pub(super) fn sheet_layout_key(ui: &Ui, p: &SheetLayoutParams<'_>) -> SheetLayoutKey {
    let ppp = ui.ctx().pixels_per_point();
    SheetLayoutKey {
        doc_revision: p.doc_revision,
        stream_epoch: p.stream_epoch,
        width_bits: (p.sheet_width * ppp).round().to_bits(),
        zoom_bits: p.zoom.to_bits(),
        ppp_bits: ppp.to_bits(),
        theme: p.resolved_theme,
        atlas_epoch: p.atlas_epoch,
        loaded_mask: p.loaded_mask,
        goal_fingerprint: p.goal_fingerprint,
    }
}

pub(super) fn build_sheet_layout(ui: &Ui, key: SheetLayoutKey, p: &SheetLayoutParams<'_>) -> Option<SheetLayoutCache> {
    let newest = p.summary.newest()?;
    let zoom = p.zoom;
    let metrics = ConversationMetrics::for_view(p.sheet_width, zoom, p.resolved_theme);
    let edge_w = (EDGE_BAR_WIDTH * zoom).max(2.0);
    let pad_x = SHEET_PAD_X * zoom;
    let pad_y = SHEET_PAD_Y * zoom;
    let content_width = (p.sheet_width - edge_w - pad_x * 2.0)
        .max(MIN_CONTENT_WIDTH)
        .min(metrics.max_column_width);

    let (two_columns, why_col_width, plan_col_width) =
        sheet_column_widths(p.summary.lane.is_some(), content_width, zoom);

    let quote_pad_x = SHEET_QUOTE_PAD_X * zoom;
    let quote_pad_y = SHEET_QUOTE_PAD_Y * zoom;
    let quote_inner_width = (why_col_width - quote_pad_x * 2.0).max(16.0);

    let painter = ui.painter();
    let heading_font = FontId::monospace((10.5 * zoom).max(8.5));
    let quote_font = FontId::proportional((13.5 * zoom).max(9.5));
    let body_font = FontId::proportional((12.5 * zoom).max(9.0));

    let built_started_with = build_started_with_section(&StartedWithBuildParams {
        painter,
        summary: p.summary,
        sanitized_goal: p.sanitized_goal,
        loaded_mask: p.loaded_mask,
        column_width: why_col_width,
        heading_font: &heading_font,
        body_font: &body_font,
        zoom,
        palette: p.palette,
    });
    let started_with_section = built_started_with.section;

    let why_heading = painter.layout_no_wrap(LABEL_WHY.to_owned(), heading_font.clone(), p.palette.dim_label);
    let quote_galley = painter.layout_job(wrapped_text_job(
        &format!("«{}»", newest.text),
        quote_inner_width,
        &quote_font,
        p.palette.quote_text,
    ));
    let quote_box_size = vec2(why_col_width, quote_galley.size().y + quote_pad_y * 2.0);

    let answers_galley = newest
        .answers
        .as_deref()
        .map(|q| layout_answers_galley(painter, q, why_col_width, &body_font, p.palette));

    let newest_loaded = (p.loaded_mask & 1) != 0;
    let go_to_message_galley = newest_loaded
        .then(|| painter.layout_no_wrap(LABEL_GO_TO_MESSAGE.to_owned(), body_font.clone(), p.palette.accent));

    let earlier = p.summary.earlier();
    let earlier_rows = build_earlier_rows(
        painter,
        earlier,
        built_started_with.skip_earlier_index,
        why_col_width,
        &body_font,
        p,
    );
    let earlier_heading = (!earlier_rows.is_empty())
        .then(|| painter.layout_no_wrap(LABEL_EARLIER.to_owned(), heading_font, p.palette.dim_label));

    let plan_section = p.summary.lane.as_ref().map(|lane| {
        build_plan_section(&PlanLayoutBuildParams {
            painter,
            lane,
            width: plan_col_width,
            zoom,
            palette: p.palette,
            resolved_theme: p.resolved_theme,
        })
    });

    let content_height = compute_sheet_content_height(
        pad_y,
        zoom,
        &SheetMeasuredParts {
            started_with_height: started_with_section.as_ref().map(|section| section.total_height),
            why_heading: &why_heading,
            quote_box_size,
            answers_galley: answers_galley.as_ref(),
            go_to_message_galley: go_to_message_galley.as_ref(),
            earlier_heading: earlier_heading.as_ref(),
            earlier_rows: &earlier_rows,
            plan_height: plan_section.as_ref().map(|plan| plan.total_height),
            two_columns,
        },
    );

    Some(SheetLayoutCache {
        key,
        summary: Arc::clone(p.summary),
        content_width,
        why_col_width,
        two_columns,
        started_with_section,
        why_heading,
        quote_galley,
        quote_box_size,
        answers_galley,
        go_to_message_galley,
        newest_block: newest.block,
        newest_loaded,
        earlier_heading,
        earlier_rows,
        plan_section,
        content_height,
    })
}

fn build_earlier_rows(
    painter: &egui::Painter,
    earlier: &[WhyAsk],
    skip_index: Option<usize>,
    content_width: f32,
    body_font: &FontId,
    p: &SheetLayoutParams<'_>,
) -> Vec<CachedEarlierRow> {
    let zoom = p.zoom;
    let palette = p.palette;
    let loaded_mask = p.loaded_mask;
    let jump_label_w = painter
        .layout_no_wrap(LABEL_JUMP.to_owned(), body_font.clone(), palette.accent)
        .size()
        .x;
    let row_pad_x = SHEET_ROW_PAD_X * zoom;
    let row_pad_y = SHEET_ROW_PAD_Y * zoom;
    let jump_gap = SHEET_JUMP_GAP * zoom;
    let mut rows = Vec::with_capacity(earlier.len());
    for (offset, ask) in earlier.iter().enumerate() {
        if skip_index == Some(offset) {
            continue;
        }
        let bit_index = offset + 1;
        let loaded = bit_index < 16 && (loaded_mask & (1u16 << bit_index)) != 0;
        let jump_galley =
            loaded.then(|| painter.layout_no_wrap(LABEL_JUMP.to_owned(), body_font.clone(), palette.accent));
        let text_max_w = if loaded {
            (content_width - row_pad_x * 2.0 - jump_label_w - jump_gap).max(MIN_CONTENT_WIDTH)
        } else {
            (content_width - row_pad_x * 2.0).max(MIN_CONTENT_WIDTH)
        };
        let text_color = if loaded { palette.quote_text } else { palette.dim_label };
        let text_galley = painter.layout_job(single_line_elide_job(
            &format!("«{}»", ask.text),
            text_max_w,
            body_font,
            text_color,
        ));
        let row_height = text_galley.size().y.max(16.0 * zoom) + row_pad_y * 2.0;
        rows.push(CachedEarlierRow {
            block: ask.block,
            loaded,
            text_galley,
            jump_galley,
            row_height,
        });
    }
    rows
}

struct SheetMeasuredParts<'a> {
    started_with_height: Option<f32>,
    why_heading: &'a Galley,
    quote_box_size: Vec2,
    answers_galley: Option<&'a Arc<Galley>>,
    go_to_message_galley: Option<&'a Arc<Galley>>,
    earlier_heading: Option<&'a Arc<Galley>>,
    earlier_rows: &'a [CachedEarlierRow],
    plan_height: Option<f32>,
    two_columns: bool,
}

fn compute_sheet_content_height(pad_y: f32, zoom: f32, parts: &SheetMeasuredParts<'_>) -> f32 {
    let heading_gap = SHEET_HEADING_GAP * zoom;
    let section_gap = SHEET_SECTION_GAP * zoom;
    let row_gap = SHEET_ROW_GAP * zoom;

    let started_with_height = parts.started_with_height.map_or(0.0, |height| height + section_gap);
    let mut why_height = parts.why_heading.size().y + heading_gap + parts.quote_box_size.y;
    if let Some(ans) = parts.answers_galley {
        why_height += heading_gap + ans.size().y;
    }
    if let Some(go) = parts.go_to_message_galley {
        why_height += heading_gap + go.size().y;
    }

    let mut earlier_height = 0.0_f32;
    if let Some(heading) = parts.earlier_heading {
        earlier_height += section_gap + heading.size().y + heading_gap;
        for (idx, row) in parts.earlier_rows.iter().enumerate() {
            if idx > 0 {
                earlier_height += row_gap;
            }
            earlier_height += row.row_height;
        }
    }

    let inner_height = match (parts.plan_height, parts.two_columns) {
        (Some(plan_h), true) => (started_with_height + why_height + earlier_height).max(plan_h),
        (Some(plan_h), false) => started_with_height + why_height + section_gap + plan_h + earlier_height,
        (None, _) => started_with_height + why_height + earlier_height,
    };
    pad_y + inner_height + pad_y
}

fn left_quote_job(ask: &WhyAsk, max_width: f32, font: &FontId, palette: &WhyStripPalette) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob {
        wrap: egui::text::TextWrapping {
            max_width,
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('…'),
        },
        ..Default::default()
    };
    job.append(
        &format!("«{}»", ask.text),
        0.0,
        TextFormat::simple(font.clone(), palette.quote_text),
    );
    if let Some(answers) = &ask.answers {
        job.append(
            &format!("  to «{answers}»"),
            0.0,
            TextFormat::simple(font.clone(), palette.dim_label),
        );
    }
    job
}

fn asked_you_job(
    question: &WhyQuestion,
    max_width: f32,
    label_font: &FontId,
    question_font: &FontId,
    palette: &WhyStripPalette,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob {
        wrap: egui::text::TextWrapping {
            max_width,
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('…'),
        },
        ..Default::default()
    };
    job.append(
        LABEL_ASKED_YOU,
        0.0,
        typeface::format(label_font, palette.accent, Weight::Semibold),
    );
    job.append(
        &format!(" «{}»", question.text),
        0.0,
        TextFormat::simple(question_font.clone(), palette.soft_text),
    );
    job
}

pub(in crate::conversation_view) fn single_line_elide_job(
    text: &str,
    max_width: f32,
    font: &FontId,
    color: Color32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::single_section(text.to_owned(), TextFormat::simple(font.clone(), color));
    job.wrap = egui::text::TextWrapping {
        max_width,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    job
}

pub(super) fn wrapped_text_job(text: &str, max_width: f32, font: &FontId, color: Color32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::single_section(text.to_owned(), TextFormat::simple(font.clone(), color));
    job.wrap.max_width = max_width;
    job
}

fn measure_single_line_width(painter: &egui::Painter, job: &egui::text::LayoutJob) -> f32 {
    painter.layout_job(job.clone()).size().x
}

pub(super) fn summary_matches(cached: &Arc<WhySummary>, current: &Arc<WhySummary>) -> bool {
    Arc::ptr_eq(cached, current) || **cached == **current
}

fn layout_semibold(painter: &egui::Painter, text: &str, font: &FontId, color: Color32) -> Arc<Galley> {
    let job = egui::text::LayoutJob::single_section(text.to_owned(), typeface::format(font, color, Weight::Semibold));
    painter.layout_job(job)
}

fn sheet_column_widths(has_lane: bool, content_width: f32, zoom: f32) -> (bool, f32, f32) {
    if has_lane && content_width >= SHEET_TWO_COL_MIN_WIDTH * zoom {
        let usable = (content_width - SHEET_COL_GAP * zoom).max(MIN_CONTENT_WIDTH * 2.0);
        let left_w = usable * (SHEET_LEFT_COL_WEIGHT / (SHEET_LEFT_COL_WEIGHT + SHEET_RIGHT_COL_WEIGHT));
        (true, left_w, usable - left_w)
    } else {
        (false, content_width, content_width)
    }
}

fn layout_answers_galley(
    painter: &egui::Painter,
    question: &str,
    max_width: f32,
    body_font: &FontId,
    palette: &WhyStripPalette,
) -> Arc<Galley> {
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = max_width;
    job.append("to ", 0.0, TextFormat::simple(body_font.clone(), palette.dim_label));
    job.append(
        &format!("«{question}»"),
        0.0,
        TextFormat::simple(body_font.clone(), palette.soft_text),
    );
    painter.layout_job(job)
}
