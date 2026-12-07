//! Default placeholder renderer for [`horizon_conversation::Embed`] blocks.

use egui::{Align, CursorIcon, FontId, Frame, Layout, Margin, Sense, Stroke, Ui, Vec2, pos2};
use horizon_conversation::{BlockId, Embed, EmbedKind};

use crate::theme;

use super::style::ConversationMetrics;
use super::{ConversationAction, exact_clicked, exact_hovered};

/// Default placeholder painter for [`Embed`] blocks.
pub fn paint_default_embed_placeholder(
    ui: &mut Ui,
    block_id: BlockId,
    embed: &Embed,
    max_width: f32,
    metrics: &ConversationMetrics,
) -> Option<ConversationAction> {
    let mut action = None;
    let inner_width = (max_width - 2.0).max(40.0);
    let frame = Frame::new()
        .fill(theme::BG_ELEVATED())
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
        .corner_radius(metrics.block_corner_radius())
        .inner_margin(Margin::ZERO);

    frame.show(ui, |ui| {
        ui.set_width(inner_width);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        action = match &embed.kind {
            EmbedKind::Image => paint_image_embed_placeholder(ui, block_id, embed, inner_width, metrics),
            EmbedKind::Other(kind_name) => {
                paint_other_embed_placeholder(ui, block_id, embed, kind_name, inner_width, metrics)
            }
        };
    });

    action
}

fn paint_image_embed_placeholder(
    ui: &mut Ui,
    block_id: BlockId,
    embed: &Embed,
    inner_width: f32,
    metrics: &ConversationMetrics,
) -> Option<ConversationAction> {
    let mut action = None;
    let body_h = metrics.embed_placeholder_height(embed.width, embed.height, inner_width);
    let (body_rect, _) = ui.allocate_exact_size(Vec2::new(inner_width, body_h), Sense::hover());

    let label_text = if embed.fallback.is_empty() {
        embed.asset.as_str()
    } else {
        embed.fallback.as_str()
    };
    let galley = ui.painter().layout(
        label_text.to_owned(),
        FontId::proportional(12.5 * metrics.zoom),
        theme::FG_SOFT(),
        (inner_width - 32.0 * metrics.zoom).max(40.0),
    );
    ui.painter().galley(
        pos2(
            body_rect.center().x - galley.size().x * 0.5,
            body_rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        theme::FG_SOFT(),
    );

    let cap_h = 26.0 * metrics.zoom;
    let (cap_rect, _) = ui.allocate_exact_size(Vec2::new(inner_width, cap_h), Sense::hover());
    ui.painter().line_segment(
        [
            pos2(cap_rect.min.x, cap_rect.min.y),
            pos2(cap_rect.max.x, cap_rect.min.y),
        ],
        Stroke::new(1.0, theme::BORDER_SUBTLE()),
    );
    let meta = if embed.width > 0 && embed.height > 0 {
        format!("{} · {} × {}", embed.asset.as_str(), embed.width, embed.height)
    } else {
        embed.asset.as_str().to_owned()
    };
    let cap_inner = cap_rect.shrink2(Vec2::new(10.0 * metrics.zoom, 0.0));
    let mut cap_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(cap_inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    cap_ui.label(
        egui::RichText::new(meta)
            .font(FontId::monospace(10.5 * metrics.zoom))
            .color(theme::FG_DIM()),
    );
    cap_ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if embed_open_button(ui, FontId::monospace(10.5 * metrics.zoom)) {
            action = Some(ConversationAction::EmbedOpenRequested {
                block_id,
                asset: embed.asset.clone(),
            });
        }
    });
    action
}

fn paint_other_embed_placeholder(
    ui: &mut Ui,
    block_id: BlockId,
    embed: &Embed,
    kind_name: &str,
    inner_width: f32,
    metrics: &ConversationMetrics,
) -> Option<ConversationAction> {
    let mut action = None;
    let pad_x = super::style::scale_i8(12.0, metrics.zoom);
    let pad_y = super::style::scale_i8(8.0, metrics.zoom);
    let content_w = (inner_width - f32::from(pad_x) * 2.0).max(40.0);
    Frame::new()
        .inner_margin(Margin::symmetric(pad_x, pad_y))
        .show(ui, |ui| {
            ui.set_width(content_w);
            ui.horizontal(|ui| {
                let label = if embed.fallback.is_empty() {
                    format!("{kind_name}: {}", embed.asset.as_str())
                } else {
                    embed.fallback.clone()
                };
                ui.label(
                    egui::RichText::new(label)
                        .font(FontId::monospace(12.0 * metrics.zoom))
                        .color(theme::FG_SOFT()),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if embed_open_button(ui, FontId::proportional(12.0 * metrics.zoom)) {
                        action = Some(ConversationAction::EmbedOpenRequested {
                            block_id,
                            asset: embed.asset.clone(),
                        });
                    }
                });
            });
        });
    action
}

fn embed_open_button(ui: &mut Ui, font: FontId) -> bool {
    let galley = ui.painter().layout_no_wrap("Open".to_owned(), font, theme::ACCENT());
    let (rect, response) = ui.allocate_exact_size(galley.size(), Sense::click());
    if exact_hovered(&response, rect) {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    ui.painter().galley(rect.min, galley, theme::ACCENT());
    exact_clicked(&response, rect)
}
