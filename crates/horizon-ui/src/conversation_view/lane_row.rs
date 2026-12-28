//! Quiet status row renderer for trailing agent lane lines.
//!
//! Renders a valid trailing `[lane <slug>] <state> ...` paragraph as one
//! selectable, naturally wrapping text galley (state word, slug, and optional
//! detail) without fills, borders, pills, icons, or interactive actions.
//! Candidate paragraphs that fail parsing fall back to standard inline
//! paragraph layout inside the cache miss closure.

use egui::text::LayoutJob;
use egui::{Color32, FontId, Ui};
use horizon_conversation::lane::is_lane_row_candidate;
use horizon_conversation::{Inline, LaneLine, LaneState, Node, QuietRow, ShowLine, quiet_row_at};

use crate::theme::{self, ResolvedTheme};
use crate::typeface::{self, Weight};

use super::ConversationAction;
use super::blocks::BlockRenderCtx;
use super::cache::{
    LayoutInputs, LayoutKeyParams, STYLE_FLAG_LANE_ROWS, TAG_LANE_ROW, hash_inline_slice, weight_style_bits,
};
use super::inline::{build_inlines_job, paint_selectable_galley_with_find};
use super::style::{ConversationMetrics, muted_text};

/// Em scale of the state word and detail text relative to `metrics.body_size`.
pub(super) const STATE_AND_DETAIL_SIZE_EM: f32 = 0.83;
/// Em scale of the monospace slug relative to `metrics.body_size`.
pub(super) const SLUG_SIZE_EM: f32 = 0.72;
/// Em gap added on the single-space separators between the three parts.
pub(super) const PART_GAP_EM: f32 = 0.5;

#[cfg(test)]
std::thread_local! {
    static LANE_ROW_PARSE_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[inline]
fn record_lane_row_parse() {
    #[cfg(test)]
    LANE_ROW_PARSE_CALLS.with(|calls| calls.set(calls.get().saturating_add(1)));
}

#[cfg(test)]
pub(super) fn reset_lane_row_parse_count() {
    LANE_ROW_PARSE_CALLS.with(|calls| calls.set(0));
}

#[cfg(test)]
#[must_use]
pub(super) fn lane_row_parse_count() -> u64 {
    LANE_ROW_PARSE_CALLS.with(std::cell::Cell::get)
}

/// Resolve the state word colour for `state` under `resolved_theme` from the
/// shared lane state word-colour table in [`crate::theme`].
#[must_use]
pub(super) fn state_word_color(state: LaneState, resolved_theme: ResolvedTheme) -> Color32 {
    theme::lane_state_word_color_for(resolved_theme, state)
}

/// Resolve the detail text colour for `state` under the active theme.
#[must_use]
pub(super) fn detail_color(state: LaneState) -> Color32 {
    match state {
        LaneState::NeedsYou => theme::FG(),
        LaneState::Working | LaneState::Waits | LaneState::Parked | LaneState::Done => theme::FG_SOFT(),
    }
}

/// Build the single [`LayoutJob`] for a parsed [`LaneLine`] inside `wrap_width`.
///
/// The concatenated job text equals [`LaneLine::row_text`] byte for byte; the
/// 0.5 em separation between parts uses `extra_letter_spacing` on each single
/// ASCII space rather than extra space characters.
#[must_use]
pub(super) fn build_lane_row_job(line: &LaneLine, wrap_width: f32, metrics: &ConversationMetrics) -> LayoutJob {
    let body = metrics.body_size;
    let word_font = FontId::proportional(STATE_AND_DETAIL_SIZE_EM * body);
    let slug_font = FontId::monospace(SLUG_SIZE_EM * body);
    let word_col = state_word_color(line.state, metrics.theme);
    let slug_col = muted_text(metrics.theme);
    let detail_col = detail_color(line.state);

    let mut word_fmt = typeface::format(&word_font, word_col, Weight::Medium);
    word_fmt.line_height = Some(metrics.body_line_height);

    let mut sep_fmt = typeface::format(&word_font, detail_col, Weight::Regular);
    sep_fmt.line_height = Some(metrics.body_line_height);
    sep_fmt.extra_letter_spacing = PART_GAP_EM * body;

    let mut slug_fmt = typeface::format(&slug_font, slug_col, Weight::Regular);
    slug_fmt.line_height = Some(metrics.body_line_height);

    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap_width.max(1.0);
    job.wrap.overflow_character = None;
    job.append(line.state.word(), 0.0, word_fmt);
    job.append(" ", 0.0, sep_fmt.clone());
    job.append(&line.slug, 0.0, slug_fmt);

    if let Some(detail) = line.row_detail() {
        let mut detail_fmt = typeface::format(&word_font, detail_col, Weight::Regular);
        detail_fmt.line_height = Some(metrics.body_line_height);
        job.append(" ", 0.0, sep_fmt);
        job.append(detail, 0.0, detail_fmt);
    }

    job
}

/// Build the single [`LayoutJob`] for a parsed [`ShowLine`] inside `wrap_width`.
///
/// The concatenated job text equals [`ShowLine::row_text`] byte for byte:
/// `"Shows"`, one space, the title, one space, and the kind word.
#[must_use]
pub(super) fn build_show_row_job(line: &ShowLine, wrap_width: f32, metrics: &ConversationMetrics) -> LayoutJob {
    let body = metrics.body_size;
    let word_font = FontId::proportional(STATE_AND_DETAIL_SIZE_EM * body);
    let kind_font = FontId::monospace(SLUG_SIZE_EM * body);
    let word_col = theme::FG_SOFT();
    let title_col = theme::FG();
    let kind_col = muted_text(metrics.theme);

    let mut word_fmt = typeface::format(&word_font, word_col, Weight::Medium);
    word_fmt.line_height = Some(metrics.body_line_height);

    let mut sep_fmt = typeface::format(&word_font, title_col, Weight::Regular);
    sep_fmt.line_height = Some(metrics.body_line_height);
    sep_fmt.extra_letter_spacing = PART_GAP_EM * body;

    let mut title_fmt = typeface::format(&word_font, title_col, Weight::Regular);
    title_fmt.line_height = Some(metrics.body_line_height);

    let mut kind_fmt = typeface::format(&kind_font, kind_col, Weight::Regular);
    kind_fmt.line_height = Some(metrics.body_line_height);

    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap_width.max(1.0);
    job.wrap.overflow_character = None;
    job.append("Shows", 0.0, word_fmt);
    job.append(" ", 0.0, sep_fmt.clone());
    job.append(&line.title, 0.0, title_fmt);
    job.append(" ", 0.0, sep_fmt);
    job.append(line.kind.word(), 0.0, kind_fmt);
    job
}

/// Render a candidate quiet status row (`[lane ...]` or `[show ...]`) at
/// `nodes[idx]`, parsing only on a layout cache miss and falling back to
/// regular paragraph layout when the candidate does not parse.
pub(super) fn render_lane_row_candidate(
    ui: &mut Ui,
    nodes: &[Node],
    idx: usize,
    inlines: &[Inline],
    wrap_width: f32,
    ctx: &mut BlockRenderCtx<'_, '_, '_>,
) {
    let body_font = ctx.metrics.body_font();
    let pixels_per_point = ui.ctx().pixels_per_point();
    let cached = ctx.pool.next_or_layout_keyed(
        ui,
        || {
            let content_hash = if is_lane_row_candidate(nodes, idx) {
                hash_lane_candidate_tail(nodes, idx)
            } else {
                hash_inline_slice(TAG_LANE_ROW, inlines)
            };
            LayoutInputs::from_params(LayoutKeyParams {
                tag: TAG_LANE_ROW,
                content_hash,
                wrap_width,
                font: &body_font,
                line_height: ctx.metrics.body_line_height,
                text_color: theme::FG(),
                bg_color: theme::PANEL_BG_ALT(),
                theme: ctx.metrics.theme,
                zoom: ctx.metrics.zoom,
                pixels_per_point,
                indent: 0.0,
                marker_width: 0.0,
                style_flags: weight_style_bits(Weight::Regular) | STYLE_FLAG_LANE_ROWS,
            })
        },
        || {
            record_lane_row_parse();
            match quiet_row_at(nodes, idx) {
                Some(QuietRow::Lane(line)) => (build_lane_row_job(&line, wrap_width, ctx.metrics), Vec::new()),
                Some(QuietRow::Show(line)) => (build_show_row_job(&line, wrap_width, ctx.metrics), Vec::new()),
                None => build_inlines_job(
                    inlines,
                    &body_font,
                    theme::FG(),
                    Weight::Regular,
                    ctx.metrics.body_line_height,
                    wrap_width,
                    ctx.metrics,
                ),
            }
        },
    );
    let (_, clicked) =
        paint_selectable_galley_with_find(ui, &cached, horizon_core::FindRole::Agent, ctx.find.as_deref_mut());
    if let Some(url) = clicked {
        ctx.actions.push(ConversationAction::LinkClicked(url));
    }
}

fn hash_lane_candidate_tail(nodes: &[Node], idx: usize) -> u64 {
    let mut combined = 0u64;
    for (offset, node) in nodes[idx..].iter().enumerate() {
        let Node::Paragraph(inlines) = node else {
            break;
        };
        let piece = hash_inline_slice(TAG_LANE_ROW, inlines);
        combined = if offset == 0 {
            piece
        } else {
            combined
                .wrapping_mul(0x0000_0100_0000_01b3)
                .wrapping_add(piece ^ 0x517c_c1b7_2722_0a95)
        };
    }
    combined
}

#[cfg(test)]
#[path = "lane_row_tests.rs"]
mod tests;
