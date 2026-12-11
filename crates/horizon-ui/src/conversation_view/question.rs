//! Interactive question card renderer with radio and multi-select options.

use egui::{FontId, Frame, Margin, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2};
use horizon_conversation::{Question, QuestionOption};

use crate::theme;
use crate::typeface::{self, Weight};

use super::blocks::{BlockRenderCtx, paint_task_checkbox};
use super::inline::paint_selectable_galley;
use super::style::ConversationMetrics;
use super::{ConversationAction, exact_clicked, exact_hovered};

/// Render an interactive question card with title, optional prompt, and selectable options.
pub fn render_question_card(ui: &mut Ui, question: &Question, ctx: &mut BlockRenderCtx<'_, '_, '_>) {
    let pad = super::style::scale_i8(12.0, ctx.metrics.zoom);
    let frame = Frame::new()
        .fill(theme::BG_ELEVATED())
        .stroke(Stroke::new(1.0, theme::BORDER_STRONG()))
        .corner_radius(ctx.metrics.card_corner_radius())
        .inner_margin(Margin::same(pad));

    frame.show(ui, |ui| {
        let inner_w = (ctx.column_width - f32::from(pad) * 2.0 - 2.0).max(80.0);
        let gap = 8.0 * ctx.metrics.zoom;
        ui.set_width(inner_w);
        // Keep item_spacing at zero so egui does not expand option hit rects into the gap.
        ui.spacing_mut().item_spacing = Vec2::ZERO;

        // Optional multi-question tabs.
        if !question.tabs.is_empty() {
            render_question_tabs(ui, question, inner_w, gap, ctx);
        }

        // Title.
        let title_font = FontId::proportional(13.5 * ctx.metrics.zoom);
        let title_cached = ctx.pool.next_or_layout(ui, || {
            let mut job = egui::text::LayoutJob::single_section(
                question.title.clone(),
                typeface::format(&title_font, theme::FG(), Weight::Bold),
            );
            job.wrap.max_width = inner_w;
            (job, Vec::new())
        });
        paint_selectable_galley(ui, &title_cached);

        // Optional prompt.
        if let Some(prompt) = &question.prompt
            && !prompt.is_empty()
        {
            ui.add_space(gap);
            let prompt_font = FontId::proportional(12.5 * ctx.metrics.zoom);
            let prompt_cached = ctx.pool.next_or_layout(ui, || {
                let mut job = egui::text::LayoutJob::single_section(
                    prompt.clone(),
                    typeface::format(&prompt_font, theme::FG_SOFT(), Weight::Regular),
                );
                job.wrap.max_width = inner_w;
                (job, Vec::new())
            });
            paint_selectable_galley(ui, &prompt_cached);
        }

        // Optional review answers.
        for item in &question.review {
            ui.add_space(gap);
            let review_font = FontId::proportional(12.0 * ctx.metrics.zoom);
            let review_line = format!("{}: {}", item.question, item.answer);
            let review_cached = ctx.pool.next_or_layout(ui, || {
                let mut job = egui::text::LayoutJob::single_section(
                    review_line.clone(),
                    typeface::format(&review_font, theme::FG_SOFT(), Weight::Regular),
                );
                job.wrap.max_width = inner_w;
                (job, Vec::new())
            });
            paint_selectable_galley(ui, &review_cached);
        }

        // Selectable options.
        for (option_index, option) in question.options.iter().enumerate() {
            ui.add_space(gap);
            if render_question_option(ui, option, question.multi_select, inner_w, ctx.metrics) {
                ctx.actions.push(ConversationAction::QuestionOptionChosen {
                    block_id: ctx.block_id,
                    option_index,
                });
            }
        }

        render_question_hint(ui, question, inner_w, gap, ctx);
    });
}

fn render_question_tabs(
    ui: &mut Ui,
    question: &Question,
    inner_w: f32,
    gap: f32,
    ctx: &mut BlockRenderCtx<'_, '_, '_>,
) {
    let tab_font = FontId::proportional(11.5 * ctx.metrics.zoom);
    let tab_cached = ctx.pool.next_or_layout(ui, || {
        let mut job = egui::text::LayoutJob::default();
        for (idx, tab) in question.tabs.iter().enumerate() {
            if idx > 0 {
                job.append(
                    "  ·  ",
                    0.0,
                    typeface::format(&tab_font, theme::FG_DIM(), Weight::Regular),
                );
            }
            let label = if tab.answered {
                format!("[x] {}", tab.title)
            } else {
                format!("[ ] {}", tab.title)
            };
            let (color, weight) = if question.active_tab == Some(idx) {
                (theme::FG(), Weight::Semibold)
            } else {
                (theme::FG_DIM(), Weight::Regular)
            };
            job.append(&label, 0.0, typeface::format(&tab_font, color, weight));
        }
        if !question.review.is_empty() || question.active_tab == Some(question.tabs.len()) {
            job.append(
                "  ·  ",
                0.0,
                typeface::format(&tab_font, theme::FG_DIM(), Weight::Regular),
            );
            let (color, weight) = if question.active_tab == Some(question.tabs.len()) {
                (theme::FG(), Weight::Semibold)
            } else {
                (theme::FG_DIM(), Weight::Regular)
            };
            job.append("Submit", 0.0, typeface::format(&tab_font, color, weight));
        }
        job.wrap.max_width = inner_w;
        (job, Vec::new())
    });
    paint_selectable_galley(ui, &tab_cached);
    ui.add_space(gap);
}

fn render_question_hint(
    ui: &mut Ui,
    question: &Question,
    inner_w: f32,
    gap: f32,
    ctx: &mut BlockRenderCtx<'_, '_, '_>,
) {
    ui.add_space(gap);
    let has_tabs = question.tabs.len() > 1;
    let has_cursor = question.multi_select || question.options.iter().filter(|o| o.selected).count() == 1;
    let hint = match (question.multi_select, has_cursor, has_tabs, question.allow_free_text) {
        (true, _, true, true) => {
            "Space to toggle · Enter to submit · ↑/↓ to navigate · ←/→ to switch · Type to answer · Esc to cancel"
        }
        (true, _, true, false) => "Space to toggle · Enter to submit · ↑/↓ to navigate · ←/→ to switch · Esc to cancel",
        (true, _, false, true) => {
            "Space to toggle · Enter to submit · ↑/↓ to navigate · Type to answer · Esc to cancel"
        }
        (true, _, false, false) => "Space to toggle · Enter to submit · ↑/↓ to navigate · Esc to cancel",
        (false, true, true, true) => {
            "Enter to select · ↑/↓ to navigate · ←/→ to switch · Type to answer · Esc to cancel"
        }
        (false, true, true, false) => "Enter to select · ↑/↓ to navigate · ←/→ to switch · Esc to cancel",
        (false, true, false, true) => "Enter to select · ↑/↓ to navigate · Type to answer · Esc to cancel",
        (false, true, false, false) => "Enter to select · ↑/↓ to navigate · Esc to cancel",
        (false, false, true, true) => "↑/↓ to navigate · ←/→ to switch · Type to answer · Esc to cancel",
        (false, false, true, false) => "↑/↓ to navigate · ←/→ to switch · Esc to cancel",
        (false, false, false, true) => "↑/↓ to navigate · Type to answer · Esc to cancel",
        (false, false, false, false) => "↑/↓ to navigate · Esc to cancel",
    };
    let hint_font = FontId::proportional(11.5 * ctx.metrics.zoom);
    let hint_cached = ctx.pool.next_or_layout(ui, || {
        let mut job = egui::text::LayoutJob::single_section(
            hint.to_owned(),
            typeface::format(&hint_font, theme::FG_DIM(), Weight::Regular),
        );
        job.wrap.max_width = inner_w;
        (job, Vec::new())
    });
    paint_selectable_galley(ui, &hint_cached);
}

fn render_question_option(
    ui: &mut Ui,
    option: &QuestionOption,
    multi_select: bool,
    inner_w: f32,
    metrics: &ConversationMetrics,
) -> bool {
    let opt_pad_x = 10.0 * metrics.zoom;
    let opt_pad_y = 6.0 * metrics.zoom;
    let gap = 9.0 * metrics.zoom;
    let indicator = if multi_select {
        metrics.task_checkbox_size
    } else {
        13.0 * metrics.zoom
    };
    let text_wrap_w = (inner_w - opt_pad_x * 2.0 - indicator - gap).max(40.0);

    let label_galley = ui.painter().layout(
        option.label.clone(),
        FontId::proportional(12.5 * metrics.zoom),
        theme::FG(),
        text_wrap_w,
    );
    let desc_gap = 2.0 * metrics.zoom;
    let desc_galley = option.description.as_deref().filter(|d| !d.is_empty()).map(|desc| {
        ui.painter().layout(
            desc.to_owned(),
            FontId::proportional(11.5 * metrics.zoom),
            theme::FG_SOFT(),
            text_wrap_w,
        )
    });

    let text_block_h = label_galley.size().y + desc_galley.as_ref().map_or(0.0, |g| desc_gap + g.size().y);
    let row_h = (text_block_h.max(indicator) + opt_pad_y * 2.0).max(metrics.question_option_min_height);

    let (row_rect, response) = ui.allocate_exact_size(Vec2::new(inner_w, row_h), Sense::click());
    let fill = if option.selected {
        ConversationMetrics::question_option_selected_fill()
    } else if exact_hovered(&response, row_rect) {
        theme::blend(theme::PANEL_BG_ALT(), theme::FG(), 0.04)
    } else {
        theme::PANEL_BG_ALT()
    };
    let border = if option.selected {
        theme::ACCENT()
    } else {
        theme::BORDER_SUBTLE()
    };

    ui.painter().rect_filled(row_rect, metrics.chip_corner_radius(), fill);
    ui.painter().rect_stroke(
        row_rect,
        metrics.chip_corner_radius(),
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );

    let text_top = row_rect.center().y - text_block_h * 0.5;
    let indicator_center_y = if desc_galley.is_some() {
        text_top + label_galley.size().y * 0.5
    } else {
        row_rect.center().y
    };

    let ind_rect = Rect::from_center_size(
        pos2(row_rect.min.x + opt_pad_x + indicator * 0.5, indicator_center_y),
        Vec2::splat(indicator),
    );
    if multi_select {
        paint_task_checkbox(ui, ind_rect, option.selected, metrics);
    } else {
        paint_radio(ui, ind_rect.center(), indicator * 0.5, option.selected, metrics.zoom);
    }

    let text_x = row_rect.min.x + opt_pad_x + indicator + gap;
    ui.painter()
        .galley(pos2(text_x, text_top), label_galley.clone(), theme::FG());
    if let Some(desc_g) = desc_galley {
        ui.painter().galley(
            pos2(text_x, text_top + label_galley.size().y + desc_gap),
            desc_g,
            theme::FG_SOFT(),
        );
    }

    exact_clicked(&response, row_rect)
}

fn paint_radio(ui: &Ui, center: egui::Pos2, radius: f32, selected: bool, zoom: f32) {
    if selected {
        ui.painter().circle_stroke(
            center,
            radius - 1.5 * zoom,
            Stroke::new((3.8 * zoom).max(2.0), theme::ACCENT()),
        );
    } else {
        ui.painter().circle_stroke(
            center,
            radius - 0.75 * zoom,
            Stroke::new((1.5 * zoom).max(1.0), theme::FG_DIM()),
        );
    }
}
