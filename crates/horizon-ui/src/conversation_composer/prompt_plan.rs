//! Wrapped Markdown prose rendering for Plan approval permission cards.

use egui::scroll_area::{ScrollBarVisibility, ScrollSource};
use egui::text::{LayoutJob, TextFormat};
use egui::{CornerRadius, FontId, Margin, RichText, ScrollArea, Stroke, Ui, vec2};
use horizon_conversation::markdown::to_nodes;
use horizon_conversation::{
    ComposerAction, DocumentLimits, Inline, InlineStyle, Node, PermissionPromptCode, escape_untrusted_display_text,
};

use super::card_text::card_size;
use super::prompt_card::show_prompt_button;
use crate::theme;
use crate::typeface::{self, Weight};

const PLAN_BOX_RADIUS: u8 = 8;
const MAX_PLAN_BOX_HEIGHT: f32 = 220.0;

/// Render a proposed plan as wrapped Markdown prose inside a vertically
/// scrollable card box.
pub(super) fn show_prompt_plan_box(
    ui: &mut Ui,
    id_salt: &str,
    code: &PermissionPromptCode,
    actions: &mut Vec<ComposerAction>,
) {
    let safe_markdown = escape_untrusted_display_text(&code.text);
    let nodes = to_nodes(&safe_markdown, &DocumentLimits);
    let italic_face = typeface::has_italic_face(ui.ctx());

    let box_frame = egui::Frame::new()
        .fill(theme::BG())
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
        .corner_radius(CornerRadius::same(PLAN_BOX_RADIUS))
        .inner_margin(Margin::symmetric(12, 9));

    box_frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        let mut scroll = egui::style::ScrollStyle::solid();
        scroll.bar_width = 6.0;
        scroll.bar_inner_margin = 4.0;
        scroll.bar_outer_margin = 0.0;
        scroll.handle_min_length = 24.0;
        ui.style_mut().spacing.scroll = scroll;

        ScrollArea::vertical()
            .id_salt((id_salt, "permission_prompt_plan"))
            .max_height(card_size(ui, MAX_PLAN_BOX_HEIGHT))
            .scroll_bar_visibility(ScrollBarVisibility::VisibleWhenNeeded)
            .scroll_source(ScrollSource::SCROLL_BAR | ScrollSource::MOUSE_WHEEL)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 6.0;
                if nodes.is_empty() {
                    ui.label(
                        RichText::new(safe_markdown)
                            .size(card_size(ui, 12.5))
                            .color(theme::FG_SOFT()),
                    );
                } else {
                    render_plan_nodes(ui, &nodes, 0, italic_face);
                }
            });
    });

    if code.truncated {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
            ui.label(
                RichText::new("Plan truncated at limit. Inspect the full plan in Terminal view.")
                    .size(card_size(ui, 11.5))
                    .color(theme::PALETTE_YELLOW()),
            );
            if show_prompt_button(
                ui,
                "Open terminal view",
                None,
                false,
                true,
                super::prompt_card::prompt_button_row_width(ui),
            ) {
                actions.push(ComposerAction::SwitchToTerminal);
            }
        });
    }
}

fn render_plan_nodes(ui: &mut Ui, nodes: &[Node], depth: usize, italic_face: bool) {
    if depth > 6 {
        return;
    }
    for node in nodes {
        match node {
            Node::Heading { level, text } => {
                let size = match level {
                    1 => 14.0,
                    2 => 13.0,
                    _ => 12.5,
                };
                let job = build_inline_job(text, card_size(ui, size), Weight::Semibold, theme::FG(), italic_face);
                ui.label(job);
            }
            Node::Paragraph(inlines) => {
                let job = build_inline_job(
                    inlines,
                    card_size(ui, 12.5),
                    Weight::Regular,
                    theme::FG_SOFT(),
                    italic_face,
                );
                ui.label(job);
            }
            Node::List { ordered, start, items } => {
                for (idx, item) in items.iter().enumerate() {
                    let marker = if *ordered {
                        format!("{}.", start.saturating_add(idx as u64))
                    } else {
                        "•".to_owned()
                    };
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.add_space(4.0);
                        ui.label(RichText::new(marker).size(card_size(ui, 12.5)).color(theme::FG_DIM()));
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 4.0;
                            render_plan_nodes(ui, &item.nodes, depth + 1, italic_face);
                        });
                    });
                }
            }
            Node::Quote(children) => {
                egui::Frame::new()
                    .inner_margin(Margin {
                        left: 10,
                        right: 0,
                        top: 2,
                        bottom: 2,
                    })
                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
                    .show(ui, |ui| {
                        render_plan_nodes(ui, children, depth + 1, italic_face);
                    });
            }
            Node::Code { text, .. } => {
                let mut job = LayoutJob::default();
                let mut fmt = TextFormat::simple(FontId::monospace(card_size(ui, 11.5)), theme::FG());
                fmt.line_height = Some(card_size(ui, 17.0));
                job.append(text, 0.0, fmt);
                ui.label(job);
            }
            Node::Table { head, rows } => {
                for row in std::iter::once(head).chain(rows.iter()) {
                    let joined: Vec<String> = row.iter().map(|cell| flatten_inlines(cell)).collect();
                    ui.label(
                        RichText::new(joined.join("  |  "))
                            .size(card_size(ui, 12.0))
                            .color(theme::FG_SOFT()),
                    );
                }
            }
            Node::Embed(embed) => {
                ui.label(
                    RichText::new(&embed.fallback)
                        .size(card_size(ui, 12.0))
                        .color(theme::FG_DIM()),
                );
            }
        }
    }
}

fn build_inline_job(
    inlines: &[Inline],
    size: f32,
    default_weight: Weight,
    default_color: egui::Color32,
    italic_face: bool,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    let line_height = (size * 1.45).round();
    for inline in inlines {
        if inline.link.is_some() {
            let mut fmt = typeface::format(&FontId::proportional(size), theme::ACCENT(), default_weight);
            fmt.line_height = Some(line_height);
            fmt.underline = Stroke::new(1.0, theme::ACCENT());
            job.append(&inline.text, 0.0, fmt);
        } else {
            let fmt = format_inline(
                size,
                line_height,
                default_weight,
                default_color,
                inline.style,
                italic_face,
            );
            job.append(&inline.text, 0.0, fmt);
        }
    }
    job
}

fn format_inline(
    size: f32,
    line_height: f32,
    default_weight: Weight,
    default_color: egui::Color32,
    style: InlineStyle,
    italic_face: bool,
) -> TextFormat {
    if style.contains(InlineStyle::CODE) {
        let mut fmt = TextFormat::simple(FontId::monospace((size - 0.5).max(10.5)), theme::ACCENT());
        fmt.background = theme::blend(theme::BG(), theme::PANEL_BG_ALT(), 0.75);
        fmt.line_height = Some(line_height);
        return fmt;
    }
    let weight = if style.contains(InlineStyle::BOLD) {
        Weight::Semibold
    } else {
        default_weight
    };
    let color = if style.contains(InlineStyle::BOLD) {
        theme::FG()
    } else {
        default_color
    };
    let mut fmt = typeface::format(&FontId::proportional(size), color, weight);
    if style.contains(InlineStyle::ITALIC) {
        typeface::set_italic(&mut fmt, italic_face);
    }
    if style.contains(InlineStyle::STRIKETHROUGH) {
        fmt.strikethrough = Stroke::new(1.0, color);
    }
    fmt.line_height = Some(line_height);
    fmt
}

fn flatten_inlines(inlines: &[Inline]) -> String {
    let mut out = String::new();
    for inline in inlines {
        out.push_str(&inline.text);
    }
    out
}
