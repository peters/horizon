//! Syntax-highlighted code block renderer with copy action and horizontal scroll.

use egui::scroll_area::{ScrollBarVisibility, ScrollSource};
use egui::text::{LayoutJob, TextFormat};
use egui::{Align, Color32, Frame, Label, Layout, Margin, Rect, ScrollArea, Sense, Stroke, Ui, Vec2, WidgetText, pos2};
use horizon_conversation::{BlockId, CodeToken, TokenClass};

use crate::theme;
use crate::typeface::{self, Weight};

use super::cache::{
    LayoutInputs, LayoutKeyParams, TAG_CODE_BODY, TAG_CODE_COPY, TAG_CODE_LANG, hash_code_content, hash_tagged_str,
    weight_style_bits,
};
use super::inline::GalleyPool;
use super::style::{ConversationMetrics, muted_text};
use super::{ConversationAction, exact_clicked, exact_hovered};
use crate::mono_text::reinforce_thin_mono_glyphs;

/// Render a fenced or indented code block with header, copy button, and horizontal scroll.
#[allow(clippy::too_many_arguments)]
pub fn render_code_block(
    ui: &mut Ui,
    block_id: BlockId,
    node_index: usize,
    language: Option<&str>,
    text: &str,
    tokens: &[CodeToken],
    available_width: f32,
    indent: f32,
    marker_width: f32,
    metrics: &ConversationMetrics,
    pool: &mut GalleyPool<'_>,
    actions: &mut Vec<ConversationAction>,
    find: Option<&mut super::find::FindPaint<'_>>,
) {
    let pixels_per_point = ui.ctx().pixels_per_point();
    let inner_width = (available_width - 2.0).max(40.0);
    let frame = Frame::new()
        .fill(theme::BG_ELEVATED())
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
        .corner_radius(metrics.block_corner_radius())
        .inner_margin(Margin::ZERO);

    frame.show(ui, |ui| {
        ui.set_width(inner_width);
        ui.spacing_mut().item_spacing = Vec2::ZERO;

        render_code_header(
            ui,
            block_id,
            language,
            text,
            inner_width,
            indent,
            marker_width,
            pixels_per_point,
            metrics,
            pool,
            actions,
        );

        // Body: never wrap, horizontally scrollable with a visible scrollbar when wider than the column.
        let cached = pool.next_or_layout_keyed(
            ui,
            || {
                let code_font = metrics.code_font();
                LayoutInputs::from_params(LayoutKeyParams {
                    tag: TAG_CODE_BODY,
                    content_hash: hash_code_content(text, tokens),
                    wrap_width: f32::INFINITY,
                    font: &code_font,
                    line_height: metrics.code_line_height,
                    text_color: theme::FG(),
                    bg_color: theme::BG_ELEVATED(),
                    theme: metrics.theme,
                    zoom: metrics.zoom,
                    pixels_per_point,
                    indent,
                    marker_width,
                    style_flags: weight_style_bits(Weight::Regular),
                })
            },
            || (build_code_job(text, tokens, metrics), Vec::new()),
        );
        let pad_x = super::style::scale_i8(12.0, metrics.zoom);
        let pad_y = super::style::scale_i8(10.0, metrics.zoom);
        Frame::new()
            .inner_margin(Margin::symmetric(pad_x, pad_y))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                configure_visible_code_scrollbar(ui, metrics.zoom);
                let scroll_out = ScrollArea::horizontal()
                    .id_salt(("conv_code_scroll", block_id.line(), node_index))
                    .scroll_bar_visibility(ScrollBarVisibility::VisibleWhenNeeded)
                    .scroll_source(ScrollSource::SCROLL_BAR | ScrollSource::MOUSE_WHEEL)
                    .show(ui, |ui| {
                        super::find::paint_galley_with_find(
                            ui,
                            &cached.galley,
                            horizon_core::FindRole::Code,
                            super::find::HorizontalReveal::Center,
                            find,
                            |ui| {
                                let response = ui.add(
                                    Label::new(WidgetText::Galley(std::sync::Arc::clone(&cached.galley)))
                                        .selectable(true),
                                );
                                let _ = reinforce_thin_mono_glyphs(ui, response.rect.min, &cached.galley, theme::FG());
                                (response.rect, ())
                            },
                        );
                    });
                paint_horizontal_overflow_cue(
                    ui,
                    scroll_out.inner_rect,
                    scroll_out.state.clamped_offset().x,
                    scroll_out.content_size.x,
                    theme::BG_ELEVATED(),
                    metrics.zoom,
                );
            });
    });
}

#[allow(clippy::too_many_arguments)]
fn render_code_header(
    ui: &mut Ui,
    block_id: BlockId,
    language: Option<&str>,
    text: &str,
    inner_width: f32,
    indent: f32,
    marker_width: f32,
    pixels_per_point: f32,
    metrics: &ConversationMetrics,
    pool: &mut GalleyPool<'_>,
    actions: &mut Vec<ConversationAction>,
) {
    let (header_rect, _) = ui.allocate_exact_size(Vec2::new(inner_width, metrics.code_header_height), Sense::hover());

    let lang_trimmed = language.map(str::trim).filter(|s| !s.is_empty());
    let pad_left = 12.0 * metrics.zoom;
    let pad_right = 6.0 * metrics.zoom;
    let header_content = egui::Rect::from_min_max(
        pos2(header_rect.min.x + pad_left, header_rect.min.y),
        pos2(
            (header_rect.max.x - pad_right).max(header_rect.min.x + pad_left),
            header_rect.max.y,
        ),
    );

    let mut header_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(header_content)
            .layout(Layout::left_to_right(Align::Center)),
    );
    if let Some(lang) = lang_trimmed {
        let lang_font = egui::FontId::proportional(0.72 * metrics.body_size);
        let lang_color = muted_text(metrics.theme);
        let lang_galley = pool
            .next_or_layout_keyed(
                &header_ui,
                || {
                    LayoutInputs::from_params(LayoutKeyParams {
                        tag: TAG_CODE_LANG,
                        content_hash: hash_tagged_str(TAG_CODE_LANG, lang),
                        wrap_width: f32::INFINITY,
                        font: &lang_font,
                        line_height: 0.0,
                        text_color: lang_color,
                        bg_color: theme::BG_ELEVATED(),
                        theme: metrics.theme,
                        zoom: metrics.zoom,
                        pixels_per_point,
                        indent,
                        marker_width,
                        style_flags: weight_style_bits(Weight::Medium),
                    })
                },
                || {
                    (
                        LayoutJob::single_section(
                            lang.to_owned(),
                            typeface::format(&lang_font, lang_color, Weight::Medium),
                        ),
                        Vec::new(),
                    )
                },
            )
            .galley;
        header_ui.label(WidgetText::Galley(lang_galley));
    }
    header_ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if copy_button(ui, indent, marker_width, metrics, pool) {
            actions.push(ConversationAction::CopyCode {
                block_id,
                text: text.to_owned(),
            });
        }
    });
}

fn configure_visible_code_scrollbar(ui: &mut Ui, zoom: f32) {
    let mut scroll = egui::style::ScrollStyle::solid();
    scroll.bar_width = (6.0 * zoom).clamp(4.0, 8.0);
    scroll.bar_inner_margin = (4.0 * zoom).clamp(2.0, 6.0);
    scroll.bar_outer_margin = 0.0;
    scroll.handle_min_length = (24.0 * zoom).max(16.0);
    ui.style_mut().spacing.scroll = scroll;
}

fn paint_horizontal_overflow_cue(ui: &Ui, inner_rect: Rect, scroll_x: f32, content_w: f32, bg: Color32, zoom: f32) {
    if content_w <= inner_rect.width() + 1.0 || scroll_x + inner_rect.width() >= content_w - 1.0 {
        return;
    }
    let fade_w = (22.0 * zoom).min(inner_rect.width() * 0.25);
    if fade_w <= 2.0 {
        return;
    }
    let steps = 4u8;
    let step_w = fade_w / f32::from(steps);
    let painter = ui.painter();
    for step in 0..steps {
        let frac = (f32::from(step) + 1.0) / f32::from(steps);
        let alpha = (frac * frac * 215.0).round();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let fill = theme::alpha(bg, alpha.clamp(0.0, 255.0) as u8);
        let x0 = inner_rect.max.x - fade_w + f32::from(step) * step_w;
        let strip = Rect::from_min_max(pos2(x0, inner_rect.min.y), pos2(x0 + step_w + 0.5, inner_rect.max.y));
        painter.rect_filled(strip, 0.0, fill);
    }
}

fn copy_button(
    ui: &mut Ui,
    indent: f32,
    marker_width: f32,
    metrics: &ConversationMetrics,
    pool: &mut GalleyPool<'_>,
) -> bool {
    let font = egui::FontId::proportional(0.72 * metrics.body_size);
    let text_color = theme::FG_SOFT();
    let pixels_per_point = ui.ctx().pixels_per_point();
    let text_galley = pool
        .next_or_layout_keyed(
            ui,
            || {
                LayoutInputs::from_params(LayoutKeyParams {
                    tag: TAG_CODE_COPY,
                    content_hash: hash_tagged_str(TAG_CODE_COPY, "Copy"),
                    wrap_width: f32::INFINITY,
                    font: &font,
                    line_height: 0.0,
                    text_color,
                    bg_color: theme::BG_ELEVATED(),
                    theme: metrics.theme,
                    zoom: metrics.zoom,
                    pixels_per_point,
                    indent,
                    marker_width,
                    style_flags: weight_style_bits(Weight::Regular),
                })
            },
            || {
                (
                    LayoutJob::single_section("Copy".to_owned(), TextFormat::simple(font.clone(), text_color)),
                    Vec::new(),
                )
            },
        )
        .galley;
    let icon_size = 12.0 * metrics.zoom;
    let gap = 5.0 * metrics.zoom;
    let pad_x = 8.0 * metrics.zoom;
    let pad_y = 3.0 * metrics.zoom;
    let total_size = Vec2::new(
        pad_x * 2.0 + icon_size + gap + text_galley.size().x,
        (pad_y * 2.0 + text_galley.size().y.max(icon_size)).min(metrics.code_header_height - 4.0 * metrics.zoom),
    );

    let (rect, response) = ui.allocate_exact_size(total_size, Sense::click());
    let hovered = exact_hovered(&response, rect);
    if hovered {
        ui.painter().rect_filled(
            rect,
            metrics.chip_corner_radius(),
            theme::blend(theme::PANEL_BG_ALT(), theme::FG(), 0.06),
        );
    }

    let color = if hovered { theme::FG() } else { theme::FG_SOFT() };

    // Draw two overlapping squares for the copy icon (matching the SVG in the design).
    let icon_origin = pos2(rect.min.x + pad_x, rect.center().y - icon_size * 0.5);
    let stroke = Stroke::new((1.2 * metrics.zoom).max(1.0), color);
    let back_rect = egui::Rect::from_min_size(
        pos2(icon_origin.x + icon_size * 0.12, icon_origin.y + icon_size * 0.12),
        Vec2::splat(icon_size * 0.55),
    );
    let front_rect = egui::Rect::from_min_size(
        pos2(icon_origin.x + icon_size * 0.34, icon_origin.y + icon_size * 0.34),
        Vec2::splat(icon_size * 0.55),
    );
    ui.painter()
        .rect_stroke(back_rect, 1.5, stroke, egui::StrokeKind::Inside);
    ui.painter().rect_filled(front_rect, 1.5, theme::BG_ELEVATED());
    ui.painter()
        .rect_stroke(front_rect, 1.5, stroke, egui::StrokeKind::Inside);

    let text_pos = pos2(
        icon_origin.x + icon_size + gap,
        rect.center().y - text_galley.size().y * 0.5,
    );
    ui.painter().galley(text_pos, text_galley, color);

    exact_clicked(&response, rect)
}

/// Build an unwrapped syntax-colored [`LayoutJob`] from `text` and [`CodeToken`]s.
///
/// Out-of-bounds, overlapping, or non-char-boundary token ranges are defensively
/// skipped so untrusted documents never panic.
#[must_use]
pub fn build_code_job(text: &str, tokens: &[CodeToken], metrics: &ConversationMetrics) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;

    let base_font = metrics.code_font();
    let default_fmt = code_format(&base_font, theme::FG(), metrics.code_line_height);

    if text.is_empty() {
        job.append("", 0.0, default_fmt);
        return job;
    }

    let mut valid_tokens: Vec<(usize, usize, TokenClass)> = tokens
        .iter()
        .filter_map(|token| {
            let start = usize::try_from(token.range.start).ok()?;
            let end = usize::try_from(token.range.end).ok()?;
            if start < end && end <= text.len() && text.is_char_boundary(start) && text.is_char_boundary(end) {
                Some((start, end, token.class))
            } else {
                None
            }
        })
        .collect();
    valid_tokens.sort_by_key(|(start, end, _)| (*start, *end));

    let mut cursor = 0usize;
    for (start, end, class) in valid_tokens {
        if start < cursor {
            continue;
        }
        if start > cursor {
            job.append(&text[cursor..start], 0.0, default_fmt.clone());
        }
        let color = ConversationMetrics::token_color(class, metrics.theme);
        job.append(
            &text[start..end],
            0.0,
            code_format(&base_font, color, metrics.code_line_height),
        );
        cursor = end;
    }

    if cursor < text.len() {
        job.append(&text[cursor..], 0.0, default_fmt);
    }

    job
}

fn code_format(font: &egui::FontId, color: egui::Color32, line_height: f32) -> TextFormat {
    let mut fmt = typeface::format(font, color, Weight::Regular);
    fmt.line_height = Some(line_height);
    fmt
}
