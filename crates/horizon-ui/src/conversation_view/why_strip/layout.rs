//! Cached text layout for the why strip and its expandable sheet (C7).

use std::sync::Arc;

use egui::{Color32, FontId, Galley, TextFormat, Ui, Vec2, vec2};
use horizon_conversation::{BlockId, WhyAsk, WhyQuestion, WhySummary};

use crate::theme::ResolvedTheme;
use crate::typeface::{self, Weight};

use super::super::style::ConversationMetrics;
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
    pub why_heading: Arc<Galley>,
    pub quote_galley: Arc<Galley>,
    pub quote_box_size: Vec2,
    pub answers_galley: Option<Arc<Galley>>,
    pub go_to_message_galley: Option<Arc<Galley>>,
    pub newest_block: BlockId,
    pub newest_loaded: bool,
    pub earlier_heading: Option<Arc<Galley>>,
    pub earlier_rows: Vec<CachedEarlierRow>,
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

    let (left_max_width, right_max_width) = split_middle_widths(
        painter,
        p,
        &StripMiddleInputs {
            middle_width,
            newest,
            asked,
            text_font: &text_font,
            asked_font: &asked_font,
        },
    );

    let left_galley = newest.map_or_else(
        || painter.layout_no_wrap(String::new(), text_font.clone(), p.palette.quote_text),
        |ask| painter.layout_job(left_quote_job(ask, left_max_width.max(1.0), &text_font, p.palette)),
    );

    let asked_galley = asked.and_then(|question| {
        (right_max_width >= 24.0 * zoom).then(|| {
            painter.layout_job(asked_you_job(
                question,
                right_max_width,
                &asked_font,
                &asked_font,
                p.palette,
            ))
        })
    });

    StripLayoutCache {
        key,
        summary: Arc::clone(p.summary),
        why_galley,
        left_galley,
        left_x_offset,
        left_max_width,
        asked_galley,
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

    let quote_pad_x = SHEET_QUOTE_PAD_X * zoom;
    let quote_pad_y = SHEET_QUOTE_PAD_Y * zoom;
    let quote_inner_width = (content_width - quote_pad_x * 2.0).max(16.0);

    let painter = ui.painter();
    let heading_font = FontId::monospace((10.5 * zoom).max(8.5));
    let quote_font = FontId::proportional((13.5 * zoom).max(9.5));
    let body_font = FontId::proportional((12.5 * zoom).max(9.0));

    let why_heading = painter.layout_no_wrap(LABEL_WHY.to_owned(), heading_font.clone(), p.palette.dim_label);
    let quote_galley = painter.layout_job(wrapped_text_job(
        &format!("«{}»", newest.text),
        quote_inner_width,
        &quote_font,
        p.palette.quote_text,
    ));
    let quote_box_size = vec2(content_width, quote_galley.size().y + quote_pad_y * 2.0);

    let answers_galley = newest.answers.as_deref().map(|q| {
        let mut job = egui::text::LayoutJob::default();
        job.wrap.max_width = content_width;
        job.append("to ", 0.0, TextFormat::simple(body_font.clone(), p.palette.dim_label));
        job.append(
            &format!("«{q}»"),
            0.0,
            TextFormat::simple(body_font.clone(), p.palette.soft_text),
        );
        painter.layout_job(job)
    });

    let newest_loaded = (p.loaded_mask & 1) != 0;
    let go_to_message_galley = newest_loaded
        .then(|| painter.layout_no_wrap(LABEL_GO_TO_MESSAGE.to_owned(), body_font.clone(), p.palette.accent));

    let earlier = p.summary.earlier();
    let earlier_heading = (!earlier.is_empty())
        .then(|| painter.layout_no_wrap(LABEL_EARLIER.to_owned(), heading_font, p.palette.dim_label));
    let earlier_rows = build_earlier_rows(painter, earlier, content_width, &body_font, p);

    let content_height = compute_sheet_content_height(
        pad_y,
        zoom,
        &SheetMeasuredParts {
            why_heading: &why_heading,
            quote_box_size,
            answers_galley: answers_galley.as_ref(),
            go_to_message_galley: go_to_message_galley.as_ref(),
            earlier_heading: earlier_heading.as_ref(),
            earlier_rows: &earlier_rows,
        },
    );

    Some(SheetLayoutCache {
        key,
        summary: Arc::clone(p.summary),
        content_width,
        why_heading,
        quote_galley,
        quote_box_size,
        answers_galley,
        go_to_message_galley,
        newest_block: newest.block,
        newest_loaded,
        earlier_heading,
        earlier_rows,
        content_height,
    })
}

fn build_earlier_rows(
    painter: &egui::Painter,
    earlier: &[WhyAsk],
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
    why_heading: &'a Galley,
    quote_box_size: Vec2,
    answers_galley: Option<&'a Arc<Galley>>,
    go_to_message_galley: Option<&'a Arc<Galley>>,
    earlier_heading: Option<&'a Arc<Galley>>,
    earlier_rows: &'a [CachedEarlierRow],
}

fn compute_sheet_content_height(pad_y: f32, zoom: f32, parts: &SheetMeasuredParts<'_>) -> f32 {
    let heading_gap = SHEET_HEADING_GAP * zoom;
    let section_gap = SHEET_SECTION_GAP * zoom;
    let row_gap = SHEET_ROW_GAP * zoom;

    let mut height = pad_y + parts.why_heading.size().y + heading_gap + parts.quote_box_size.y;
    if let Some(ans) = parts.answers_galley {
        height += heading_gap + ans.size().y;
    }
    if let Some(go) = parts.go_to_message_galley {
        height += heading_gap + go.size().y;
    }
    if let Some(heading) = parts.earlier_heading {
        height += section_gap + heading.size().y + heading_gap;
        for (idx, row) in parts.earlier_rows.iter().enumerate() {
            if idx > 0 {
                height += row_gap;
            }
            height += row.row_height;
        }
    }
    height + pad_y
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

fn single_line_elide_job(text: &str, max_width: f32, font: &FontId, color: Color32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::single_section(text.to_owned(), TextFormat::simple(font.clone(), color));
    job.wrap = egui::text::TextWrapping {
        max_width,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    job
}

fn wrapped_text_job(text: &str, max_width: f32, font: &FontId, color: Color32) -> egui::text::LayoutJob {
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
