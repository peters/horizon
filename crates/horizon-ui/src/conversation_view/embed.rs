//! Painters for [`horizon_conversation::Embed`] blocks: decoded images,
//! reserved placeholders, compact failure states, and unknown-kind chips.

use egui::epaint::RectShape;
use egui::{
    Align, Color32, CornerRadius, CursorIcon, FontId, Frame, Layout, Margin, Rect, Sense, Stroke, TextureId, Ui, Vec2,
    pos2,
};
use horizon_conversation::embeds::is_forbidden_asset_char;
use horizon_conversation::{BlockId, Embed, EmbedKind, embed_file_name};
use horizon_core::conversation_assets::ImageLoadFailure;

use crate::theme;

use super::style::ConversationMetrics;
use super::{ConversationAction, exact_clicked, exact_hovered};

/// Maximum number of characters shown for an embed file name or fallback label.
pub const MAX_EMBED_DISPLAY_TEXT_CHARS: usize = 120;

/// User-facing status label for an embed failure.
///
/// `Missing` and `Refused` intentionally display the exact same text so the UI
/// never reveals whether a path outside allowed roots exists on disk.
#[must_use]
pub const fn embed_failure_label(failure: ImageLoadFailure) -> &'static str {
    match failure {
        ImageLoadFailure::Missing | ImageLoadFailure::Refused => "Image unavailable",
        ImageLoadFailure::TooLarge => "Image too large",
        ImageLoadFailure::DecodeError => "Could not decode image",
    }
}

/// Strip control and bidi/invisible formatting characters and bound display text
/// to `max_chars` Unicode scalar values without slicing mid-character.
#[must_use]
pub fn sanitize_embed_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut count = 0usize;
    for ch in raw.chars() {
        if is_forbidden_asset_char(ch) {
            continue;
        }
        if count == max_chars {
            out.pop();
            out.push('…');
            break;
        }
        out.push(ch);
        count += 1;
    }
    out
}

/// Render state supplied to [`paint_image_embed`] for an [`EmbedKind::Image`] block.
#[derive(Clone, Copy, Debug)]
pub enum ImageEmbedPaintState {
    /// Pixels are not uploaded yet; draw a quiet reserved box of the exact target height.
    Placeholder {
        known_size: Option<[u32; 2]>,
        byte_len: Option<u64>,
    },
    /// Pixels are uploaded to GPU texture `texture_id`.
    Ready {
        texture_id: TextureId,
        file_size: [u32; 2],
        byte_len: Option<u64>,
    },
    /// Resolution or decoding failed; draw a compact text status row.
    Failed(ImageLoadFailure),
}

/// Default placeholder painter for [`Embed`] blocks when no image cache is attached.
pub fn paint_default_embed_placeholder(
    ui: &mut Ui,
    block_id: BlockId,
    embed: &Embed,
    max_width: f32,
    metrics: &ConversationMetrics,
) -> Option<ConversationAction> {
    match &embed.kind {
        EmbedKind::Image => {
            let known_size = (embed.width > 0 && embed.height > 0).then_some([embed.width, embed.height]);
            paint_image_embed(
                ui,
                block_id,
                embed,
                max_width,
                metrics,
                ImageEmbedPaintState::Placeholder {
                    known_size,
                    byte_len: None,
                },
            )
        }
        EmbedKind::Other(kind_name) => paint_unknown_embed(ui, block_id, embed, kind_name, max_width, metrics),
    }
}

/// Paint an [`EmbedKind::Image`] block in placeholder, decoded, or failure state.
pub fn paint_image_embed(
    ui: &mut Ui,
    block_id: BlockId,
    embed: &Embed,
    max_width: f32,
    metrics: &ConversationMetrics,
    state: ImageEmbedPaintState,
) -> Option<ConversationAction> {
    if let ImageEmbedPaintState::Failed(failure) = state {
        return paint_failed_embed(ui, block_id, embed, failure, max_width, metrics);
    }

    let mut action = None;
    let inner_width = (max_width - 2.0).max(40.0);
    let radius = metrics.block_corner_radius();
    let frame = Frame::new()
        .fill(theme::BG_ELEVATED())
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
        .corner_radius(radius)
        .inner_margin(Margin::ZERO);

    frame.show(ui, |ui| {
        ui.set_width(inner_width);
        ui.spacing_mut().item_spacing = Vec2::ZERO;

        let (dims, byte_len, texture) = match state {
            ImageEmbedPaintState::Placeholder { known_size, byte_len } => {
                let d =
                    known_size.or_else(|| (embed.width > 0 && embed.height > 0).then_some([embed.width, embed.height]));
                (d, byte_len, None)
            }
            ImageEmbedPaintState::Ready {
                texture_id,
                file_size,
                byte_len,
            } => (Some(file_size), byte_len, Some(texture_id)),
            ImageEmbedPaintState::Failed(_) => unreachable!(),
        };

        let (w, h) = dims.map_or((0, 0), |[w, h]| (w, h));
        let (body_h, fitted_size) = metrics.embed_image_box_size(w, h, inner_width);
        let sense = if texture.is_some() {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (body_rect, body_resp) = ui.allocate_exact_size(Vec2::new(inner_width, body_h), sense);

        if let Some(texture_id) = texture {
            if exact_hovered(&body_resp, body_rect) {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if exact_clicked(&body_resp, body_rect) {
                action = Some(ConversationAction::EmbedOpenRequested {
                    block_id,
                    asset: embed.asset.clone(),
                });
            }
            let img_rect = Rect::from_center_size(body_rect.center(), fitted_size);
            let top_radius = if (img_rect.width() - body_rect.width()).abs() <= 1.5
                && (img_rect.height() - body_rect.height()).abs() <= 1.5
            {
                CornerRadius {
                    nw: metrics.block_radius,
                    ne: metrics.block_radius,
                    sw: 0,
                    se: 0,
                }
            } else {
                CornerRadius::ZERO
            };
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            ui.painter()
                .add(RectShape::filled(img_rect, top_radius, Color32::WHITE).with_texture(texture_id, uv));
        } else {
            paint_quiet_placeholder_body(ui, body_rect, embed, inner_width, metrics);
        }

        if let Some(cap_action) = paint_image_caption_bar(ui, block_id, embed, dims, byte_len, inner_width, metrics) {
            action = Some(cap_action);
        }
    });

    action
}

fn paint_quiet_placeholder_body(
    ui: &Ui,
    body_rect: Rect,
    embed: &Embed,
    inner_width: f32,
    metrics: &ConversationMetrics,
) {
    let raw_label = if embed.fallback.is_empty() {
        embed_file_name(embed.asset.as_str())
    } else {
        embed.fallback.as_str()
    };
    let label_text = sanitize_embed_display_text(raw_label, MAX_EMBED_DISPLAY_TEXT_CHARS);
    let galley = ui.painter().layout(
        label_text,
        FontId::proportional(12.5 * metrics.zoom),
        theme::FG_DIM(),
        (inner_width - 32.0 * metrics.zoom).max(40.0),
    );
    ui.painter().galley(
        pos2(
            body_rect.center().x - galley.size().x * 0.5,
            body_rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        theme::FG_DIM(),
    );
}

fn paint_image_caption_bar(
    ui: &mut Ui,
    block_id: BlockId,
    embed: &Embed,
    dims: Option<[u32; 2]>,
    byte_len: Option<u64>,
    inner_width: f32,
    metrics: &ConversationMetrics,
) -> Option<ConversationAction> {
    let mut action = None;
    let cap_h = 26.0 * metrics.zoom;
    let (cap_rect, _) = ui.allocate_exact_size(Vec2::new(inner_width, cap_h), Sense::hover());
    ui.painter().line_segment(
        [
            pos2(cap_rect.min.x, cap_rect.min.y),
            pos2(cap_rect.max.x, cap_rect.min.y),
        ],
        Stroke::new(1.0, theme::BORDER_SUBTLE()),
    );

    let file_name = sanitize_embed_display_text(embed_file_name(embed.asset.as_str()), MAX_EMBED_DISPLAY_TEXT_CHARS);
    let meta = match (dims, byte_len) {
        (Some([w, h]), Some(bytes)) if w > 0 && h > 0 => {
            format!("{file_name} · {w} × {h} · {}", format_byte_size(bytes))
        }
        (Some([w, h]), None) if w > 0 && h > 0 => format!("{file_name} · {w} × {h}"),
        (None, Some(bytes)) => format!("{file_name} · {}", format_byte_size(bytes)),
        _ => file_name,
    };

    let cap_inner = cap_rect.shrink2(Vec2::new(10.0 * metrics.zoom, 0.0));
    let mut cap_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(cap_inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    paint_embed_mono_label(
        &mut cap_ui,
        meta,
        FontId::monospace(10.5 * metrics.zoom),
        theme::FG_DIM(),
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

fn paint_failed_embed(
    ui: &mut Ui,
    block_id: BlockId,
    embed: &Embed,
    failure: ImageLoadFailure,
    max_width: f32,
    metrics: &ConversationMetrics,
) -> Option<ConversationAction> {
    let mut action = None;
    let inner_width = (max_width - 2.0).max(40.0);
    let pad_x = super::style::scale_i8(12.0, metrics.zoom);
    let pad_y = super::style::scale_i8(8.0, metrics.zoom);
    let content_w = (inner_width - f32::from(pad_x) * 2.0).max(40.0);

    let frame = Frame::new()
        .fill(theme::BG_ELEVATED())
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
        .corner_radius(metrics.block_corner_radius())
        .inner_margin(Margin::symmetric(pad_x, pad_y));

    frame.show(ui, |ui| {
        ui.set_width(content_w);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let file_name =
                sanitize_embed_display_text(embed_file_name(embed.asset.as_str()), MAX_EMBED_DISPLAY_TEXT_CHARS);
            paint_embed_mono_label(ui, file_name, FontId::monospace(11.5 * metrics.zoom), theme::FG_SOFT());
            ui.label(
                egui::RichText::new(format!(" · {}", embed_failure_label(failure)))
                    .font(FontId::proportional(11.5 * metrics.zoom))
                    .color(theme::FG_DIM()),
            );
            if failure.allows_open() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if embed_open_button(ui, FontId::proportional(11.5 * metrics.zoom)) {
                        action = Some(ConversationAction::EmbedOpenRequested {
                            block_id,
                            asset: embed.asset.clone(),
                        });
                    }
                });
            }
        });
    });

    action
}

/// Paint an embed of an unknown kind as a compact file row with its file name and **Open**.
pub fn paint_unknown_embed(
    ui: &mut Ui,
    block_id: BlockId,
    embed: &Embed,
    _kind_name: &str,
    max_width: f32,
    metrics: &ConversationMetrics,
) -> Option<ConversationAction> {
    let mut action = None;
    let inner_width = (max_width - 2.0).max(40.0);
    let pad_x = super::style::scale_i8(12.0, metrics.zoom);
    let pad_y = super::style::scale_i8(7.0, metrics.zoom);
    let content_w = (inner_width - f32::from(pad_x) * 2.0).max(40.0);

    let frame = Frame::new()
        .fill(theme::PANEL_BG_ALT())
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
        .corner_radius(metrics.chip_corner_radius())
        .inner_margin(Margin::symmetric(pad_x, pad_y));

    frame.show(ui, |ui| {
        ui.set_width(content_w);
        ui.horizontal(|ui| {
            let file_name =
                sanitize_embed_display_text(embed_file_name(embed.asset.as_str()), MAX_EMBED_DISPLAY_TEXT_CHARS);
            let fallback = sanitize_embed_display_text(&embed.fallback, MAX_EMBED_DISPLAY_TEXT_CHARS);
            let label = if fallback.is_empty() || fallback == file_name {
                file_name
            } else {
                format!("{file_name} · {fallback}")
            };
            paint_embed_mono_label(ui, label, FontId::monospace(12.0 * metrics.zoom), theme::FG_SOFT());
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

fn paint_embed_mono_label(ui: &mut Ui, text: String, font: FontId, color: Color32) {
    let galley = ui.painter().layout_no_wrap(text, font, color);
    let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
    let layer_scale = ui
        .ctx()
        .layer_transform_to_global(ui.layer_id())
        .map_or(1.0, |transform| transform.scaling);
    let effective_scale = layer_scale * ui.ctx().pixels_per_point();
    if effective_scale > 0.0 && effective_scale < 1.0 {
        // In JetBrains Mono at 10.5..=12.0 pt on a 1x display, thin horizontal
        // glyphs ('-' and '_') rasterize to a 1-px-tall quad. Under a canvas
        // zoom below 1.0, that quad shrinks below 1 physical pixel and can miss
        // every pixel center, making hyphens disappear into a blank gap. Paint
        // a 1.05-physical-pixel bar at the glyph's exact position so it always
        // hits a pixel center.
        let min_h = 1.05 / effective_scale;
        for row in &galley.rows {
            for glyph in &row.glyphs {
                let uv = glyph.uv_rect;
                if uv.size.x > 0.0 && uv.size.y > 0.0 && uv.size.y * effective_scale < 1.0 {
                    let glyph_min = rect.min + glyph.pos.to_vec2() + uv.offset;
                    let center_y = glyph_min.y + uv.size.y * 0.5;
                    let bar = Rect::from_min_max(
                        pos2(glyph_min.x, center_y - min_h * 0.5),
                        pos2(glyph_min.x + uv.size.x, center_y + min_h * 0.5),
                    );
                    ui.painter().rect_filled(bar, CornerRadius::ZERO, color);
                }
            }
        }
    }
    ui.painter().galley(rect.min, galley, color);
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

fn format_byte_size(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    if bytes >= MIB {
        #[allow(clippy::cast_precision_loss)]
        let mb = (bytes as f64) / (MIB as f64);
        format!("{mb:.1} MB")
    } else if bytes >= KIB {
        let kb = (bytes + KIB / 2) / KIB;
        format!("{kb} kB")
    } else {
        format!("{bytes} B")
    }
}
