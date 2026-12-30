//! Painters for [`horizon_conversation::Embed`] blocks: decoded images,
//! reserved placeholders, failure states in the reserved box, and unknown-kind chips.

use std::time::Duration;

use egui::epaint::RectShape;
use egui::{
    Align, Color32, CornerRadius, CursorIcon, FontId, Frame, Layout, Margin, Rect, Sense, Stroke, TextureId, Ui, Vec2,
    pos2,
};
use horizon_conversation::embeds::is_forbidden_asset_char;
use horizon_conversation::{BlockId, Embed, EmbedKind, embed_file_name};
use horizon_core::conversation_assets::ImageLoadFailure;
use horizon_core::picture::valid_picture_dims;

use crate::theme;

use super::embed_download::format_byte_size;
use super::style::{self, ConversationMetrics};
use super::unfound_guess::is_unfound_guess;
use super::why_strip::single_line_elide_job;
use super::{ConversationAction, EmbedPainter, exact_clicked, exact_hovered};
use crate::mono_text::paint_mono_galley;

/// Maximum number of characters shown for an embed file name or fallback label.
pub const MAX_EMBED_DISPLAY_TEXT_CHARS: usize = 120;

/// Height of the image embed caption bar at 100 % zoom (logical points).
///
/// Shared by `virtual_list/estimate.rs`, [`measure_image_embed_height`], and
/// [`paint_image_embed`] so placeholder, decoded, and estimated heights agree
/// to the exact pixel.
pub const IMAGE_CAPTION_HEIGHT: f32 = 26.0;

/// Width of the subtle 1 px border around an image embed frame (logical points).
pub const EMBED_FRAME_BORDER_WIDTH: f32 = 1.0;

/// Minimum inner width of an image embed frame (logical points).
const EMBED_MIN_INNER_WIDTH: f32 = 40.0;

/// Corner radius of the picture embed and placeholder card at 100 % zoom
/// (logical points).
pub const EMBED_CARD_RADIUS: f32 = 8.0;

/// Full cycle duration of the subtle loading shimmer (1.4 s).
pub const SHIMMER_PERIOD_SECS: f64 = 1.4;

/// Repaint interval while an actively loading placeholder shimmer is visible
/// (~31 Hz).
pub const SHIMMER_REPAINT_INTERVAL: Duration = Duration::from_millis(32);

/// Static skeleton fill blend on `PANEL_BG_ALT` toward `FG` (used under reduced
/// motion or when the placeholder dwells after loading completes).
pub const SKELETON_STATIC_BLEND: f32 = 0.05;

/// Lower bound of the subtle loading shimmer blend on `PANEL_BG_ALT` toward `FG`.
pub const SKELETON_SHIMMER_MIN_BLEND: f32 = 0.03;

/// Upper bound of the subtle loading shimmer blend on `PANEL_BG_ALT` toward `FG`.
pub const SKELETON_SHIMMER_MAX_BLEND: f32 = 0.09;

/// Whether **Open** on conversation file and picture cards can open the file
/// on this device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EmbedOpenPolicy {
    /// Local panel: **Open** opens the resolved file with the OS viewer.
    #[default]
    Local,
    /// Synced away mirror panel: the file lives on the home device and cannot
    /// be opened locally.
    RemoteHomeOnly,
}

/// Disabled-reason text for an **Open** control, or `None` when local open is
/// available. One total function over [`EmbedOpenPolicy`].
#[must_use]
pub const fn embed_open_disabled_reason(policy: EmbedOpenPolicy) -> Option<&'static str> {
    match policy {
        EmbedOpenPolicy::Local => None,
        EmbedOpenPolicy::RemoteHomeOnly => Some("This file is on the home device"),
    }
}

/// User-facing status label for an embed failure. One total function over
/// [`ImageLoadFailure`].
///
/// `Missing` and `Refused` intentionally display the exact same text so the UI
/// never reveals whether a path outside allowed roots exists on disk.
#[must_use]
pub const fn embed_failure_label(failure: ImageLoadFailure) -> &'static str {
    match failure {
        ImageLoadFailure::Missing | ImageLoadFailure::Refused => "Image unavailable",
        ImageLoadFailure::TooLarge => "Image too large",
        ImageLoadFailure::DecodeError => "Could not decode image",
        ImageLoadFailure::Transient => "Picture not loaded: home is busy",
        ImageLoadFailure::RequestRefused => "Picture not loaded: request refused",
        ImageLoadFailure::UnsupportedByHome => "Picture not loaded: home does not send pictures",
        ImageLoadFailure::StreamNotReady => "Picture not loaded: stream not ready",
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

/// Visual treatment of a picture placeholder box before pixels are painted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlaceholderVisual {
    /// Quiet reserved box shown for static previews or non-loading placeholders
    /// (for example over-budget or retry-wait entries).
    #[default]
    Static,
    /// Quiet reserved box shown only while the anti-flash gate is `Pending`
    /// (at most the 120 ms delay) or for the single-frame handoff before
    /// decoded pixels upload.
    AntiFlashDelay,
    /// Approved loading skeleton: rounded rectangle (radius 8), quiet skeleton
    /// fill, subtle border, and centred `'Loading picture'` caption in `FG_SOFT`.
    /// When `shimmer` is `true` and reduced motion is off, the fill shimmers
    /// over [`SHIMMER_PERIOD_SECS`].
    Loading { shimmer: bool },
}

/// Render state supplied to [`paint_image_embed`] for an [`EmbedKind::Image`] block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageEmbedPaintState {
    /// Pixels are not uploaded yet (or the loading skeleton is completing its
    /// minimum dwell); draw a placeholder box of the exact target height.
    Placeholder {
        known_size: Option<[u32; 2]>,
        byte_len: Option<u64>,
        visual: PlaceholderVisual,
    },
    /// Pixels are uploaded to GPU texture `texture_id`. With `standard_box`, the row keeps
    /// the standard box that it showed before the size was known, and the picture is fitted
    /// into that box.
    Ready {
        texture_id: TextureId,
        file_size: [u32; 2],
        byte_len: Option<u64>,
        standard_box: bool,
    },
    /// Resolution or decoding failed; draw the failure text in the reserved box. `box_size`
    /// is the size that reserves the box, or `None` for the standard box.
    Failed {
        failure: ImageLoadFailure,
        box_size: Option<[u32; 2]>,
    },
}

impl ImageEmbedPaintState {
    /// The size that reserves the box of the row, or `None` for the standard box. This is the
    /// one rule for the height of a picture row in each state.
    #[must_use]
    pub fn box_size(self, embed: &Embed) -> Option<[u32; 2]> {
        match self {
            Self::Placeholder { known_size, .. }
            | Self::Failed {
                box_size: known_size, ..
            } => known_size.or_else(|| valid_picture_dims(embed.width, embed.height)),
            Self::Ready {
                file_size,
                standard_box,
                ..
            } => (!standard_box).then_some(file_size),
        }
    }
}

/// Result of painting an [`EmbedKind::Image`] block, including whether its body
/// intersected the active clip rectangle on screen.
#[derive(Clone, Debug, Default)]
pub struct ImageEmbedPaintOutput {
    pub action: Option<ConversationAction>,
    pub body_visible: bool,
    /// Whether a part of the row (body, caption or border) is in the clip rectangle.
    pub row_visible: bool,
}

#[derive(Clone, Copy, Debug)]
struct ImageEmbedLayout {
    /// Width inside the border of the card.
    card_width: f32,
    body_height: f32,
    caption_height: f32,
    fitted_size: Vec2,
}

/// Inner content width of an image embed frame inside `max_width` logical points.
#[must_use]
pub fn embed_inner_width(max_width: f32) -> f32 {
    (max_width - EMBED_FRAME_BORDER_WIDTH * 2.0).max(EMBED_MIN_INNER_WIDTH)
}

#[must_use]
fn image_embed_vertical_heights(raw_body_h: f32, zoom: f32) -> (f32, f32, f32) {
    let body_height = raw_body_h.ceil();
    let caption_height = (IMAGE_CAPTION_HEIGHT * zoom).round().max(1.0);
    let total_height = body_height + caption_height + EMBED_FRAME_BORDER_WIDTH * 2.0;
    (body_height, caption_height, total_height)
}

/// Smallest width of a picture card at 1x zoom, with space for the caption and the failure text.
const PICTURE_CARD_MIN_WIDTH: f32 = 480.0;

/// Width inside the border of a picture card. The card is as wide as its picture, so a small
/// picture has no empty area beside it in a wide panel. A row with the standard box has the
/// smallest width. The width comes from the reserved box and never changes the height.
fn picture_card_width(boxed_width: Option<f32>, inner_width: f32, zoom: f32) -> f32 {
    let smallest = PICTURE_CARD_MIN_WIDTH * zoom;
    boxed_width
        .map_or(smallest, |width| width.ceil().max(smallest))
        .min(inner_width)
}

/// Layout of a picture row. `box_size` reserves the body (`None` gives the standard box).
/// `picture_size` is the size of the picture that is drawn in the body: a picture in the
/// standard box keeps its aspect ratio and is not made larger.
#[must_use]
fn image_embed_layout(
    box_size: Option<[u32; 2]>,
    picture_size: Option<[u32; 2]>,
    max_width: f32,
    metrics: &ConversationMetrics,
) -> ImageEmbedLayout {
    let inner_width = embed_inner_width(max_width);
    let (w, h) = box_size.map_or((0, 0), |[w, h]| (w, h));
    let (raw_body_h, natural_fit) = metrics.embed_image_box_size(w, h, inner_width);
    let (body_height, caption_height, _) = image_embed_vertical_heights(raw_body_h, metrics.zoom);
    let boxed_width = (w > 0 && h > 0).then_some(natural_fit.x);
    let card_width = picture_card_width(boxed_width, inner_width, metrics.zoom);
    let fitted_size = match (box_size, picture_size) {
        (None, Some([pw, ph])) if pw > 0 && ph > 0 => {
            #[allow(clippy::cast_precision_loss)]
            let (pw, ph) = (pw as f32, ph as f32);
            let scale = (card_width / pw).min(body_height / ph).min(1.0);
            Vec2::new((pw * scale).max(1.0), (ph * scale).max(1.0))
        }
        _ => natural_fit,
    };
    ImageEmbedLayout {
        card_width,
        body_height,
        caption_height,
        fitted_size,
    }
}

/// Exact total rendered height of an [`EmbedKind::Image`] block in each state for the box
/// size `dims` inside `max_width`, shared by `virtual_list/estimate.rs`,
/// [`measure_image_embed_height`], and [`paint_image_embed`].
#[must_use]
pub fn image_embed_total_height(dims: Option<[u32; 2]>, max_width: f32, metrics: &ConversationMetrics) -> f32 {
    let inner_width = embed_inner_width(max_width);
    let (w, h) = dims.map_or((0, 0), |[w, h]| (w, h));
    let raw_body_h = metrics.embed_placeholder_height(w, h, inner_width);
    image_embed_vertical_heights(raw_body_h, metrics.zoom).2
}

/// Compute the quiet theme-aware skeleton fill on Horizon's resting tint ladder
/// (`0.03..=0.09` blend of `PANEL_BG_ALT` toward `FG`, or static `0.05` under
/// reduced motion).
#[must_use]
pub fn shimmer_fill(now_secs: f64, reduced_motion: bool) -> Color32 {
    let base = theme::PANEL_BG_ALT();
    if reduced_motion || !now_secs.is_finite() {
        return theme::blend(base, theme::FG(), SKELETON_STATIC_BLEND);
    }
    let angle = (now_secs / SHIMMER_PERIOD_SECS) * std::f64::consts::TAU;
    #[allow(clippy::cast_possible_truncation)]
    let wave = (0.5 - 0.5 * angle.cos()) as f32;
    let amount = SKELETON_SHIMMER_MIN_BLEND + (SKELETON_SHIMMER_MAX_BLEND - SKELETON_SHIMMER_MIN_BLEND) * wave;
    theme::blend(base, theme::FG(), amount)
}

/// Centred caption painted inside an active loading picture placeholder.
#[must_use]
pub fn loading_placeholder_caption(dims: Option<[u32; 2]>) -> String {
    match dims {
        Some([w, h]) if w > 0 && h > 0 => format!("Loading picture \u{00b7} {w} \u{00d7} {h}"),
        _ => "Loading picture".to_owned(),
    }
}

/// Pure read-only measurement of an [`Embed`] block's default placeholder height,
/// matching [`paint_default_embed_placeholder`] without side effects.
#[must_use]
pub fn measure_default_embed_placeholder_height(
    ui: &mut Ui,
    embed: &Embed,
    max_width: f32,
    metrics: &ConversationMetrics,
) -> f32 {
    match &embed.kind {
        EmbedKind::Image => {
            let known_size = valid_picture_dims(embed.width, embed.height);
            measure_image_embed_height(
                ui,
                embed,
                max_width,
                metrics,
                ImageEmbedPaintState::Placeholder {
                    known_size,
                    byte_len: None,
                    visual: PlaceholderVisual::Static,
                },
            )
        }
        EmbedKind::Other(kind_name) => measure_unknown_embed_height(ui, embed, kind_name, max_width, metrics),
    }
}

/// Pure read-only measurement of an [`EmbedKind::Image`] block's rendered height
/// for `state`, matching [`paint_image_embed`] without mutating any embed cache.
/// The height comes only from [`ImageEmbedPaintState::box_size`], thus a change of
/// state with the same box size does not change the height.
#[must_use]
pub fn measure_image_embed_height(
    _ui: &mut Ui,
    embed: &Embed,
    max_width: f32,
    metrics: &ConversationMetrics,
    state: ImageEmbedPaintState,
) -> f32 {
    image_embed_total_height(state.box_size(embed), max_width, metrics)
}

/// Pure read-only measurement of an [`EmbedKind::Other`] block's rendered height,
/// matching [`paint_unknown_embed`] without mutating any embed cache.
#[must_use]
pub fn measure_unknown_embed_height(
    ui: &mut Ui,
    embed: &Embed,
    kind_name: &str,
    max_width: f32,
    metrics: &ConversationMetrics,
) -> f32 {
    let mut child = Ui::new(
        ui.ctx().clone(),
        egui::Id::unique(("conv_embed_measure_other", embed.asset.as_str())),
        egui::UiBuilder::new()
            .layer_id(ui.layer_id())
            .style(std::sync::Arc::clone(ui.style()))
            .max_rect(Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(max_width, 1000.0)))
            .layout(Layout::top_down(Align::Min))
            .sizing_pass()
            .invisible(),
    );
    child.set_clip_rect(Rect::NOTHING);
    let _ = paint_unknown_embed(&mut child, BlockId(0), embed, kind_name, max_width, metrics);
    child.min_rect().height()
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
            let known_size = valid_picture_dims(embed.width, embed.height);
            paint_image_embed(
                ui,
                block_id,
                embed,
                max_width,
                metrics,
                ImageEmbedPaintState::Placeholder {
                    known_size,
                    byte_len: None,
                    visual: PlaceholderVisual::Static,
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
    paint_image_embed_with_visibility(ui, block_id, embed, max_width, metrics, state).action
}

/// Paint an [`EmbedKind::Image`] block and report whether its body intersected
/// the active clip rectangle on screen.
pub fn paint_image_embed_with_visibility(
    ui: &mut Ui,
    block_id: BlockId,
    embed: &Embed,
    max_width: f32,
    metrics: &ConversationMetrics,
    state: ImageEmbedPaintState,
) -> ImageEmbedPaintOutput {
    let default_visual = match state {
        ImageEmbedPaintState::Placeholder { visual, .. } => visual,
        ImageEmbedPaintState::Ready { .. } | ImageEmbedPaintState::Failed { .. } => PlaceholderVisual::Static,
    };
    paint_image_embed_with_on_visible(ui, block_id, embed, max_width, metrics, state, || default_visual)
}

/// Paint an [`EmbedKind::Image`] block in placeholder, decoded, or failure
/// state with an explicit [`EmbedOpenPolicy`].
pub fn paint_image_embed_with_policy(
    ui: &mut Ui,
    block_id: BlockId,
    embed: &Embed,
    max_width: f32,
    metrics: &ConversationMetrics,
    state: ImageEmbedPaintState,
    open_policy: EmbedOpenPolicy,
) -> Option<ConversationAction> {
    let default_visual = match state {
        ImageEmbedPaintState::Placeholder { visual, .. } => visual,
        ImageEmbedPaintState::Ready { .. } | ImageEmbedPaintState::Failed { .. } => PlaceholderVisual::Static,
    };
    paint_image_embed_with_on_visible_and_policy(ui, block_id, embed, max_width, metrics, state, open_policy, || {
        default_visual
    })
    .action
}

/// Paint an [`EmbedKind::Image`] block, resolving the placeholder visual via
/// `resolve_visible_visual` only when the placeholder body intersects the
/// active clip rectangle on screen.
pub fn paint_image_embed_with_on_visible(
    ui: &mut Ui,
    block_id: BlockId,
    embed: &Embed,
    max_width: f32,
    metrics: &ConversationMetrics,
    state: ImageEmbedPaintState,
    resolve_visible_visual: impl FnOnce() -> PlaceholderVisual,
) -> ImageEmbedPaintOutput {
    paint_image_embed_with_on_visible_and_policy(
        ui,
        block_id,
        embed,
        max_width,
        metrics,
        state,
        EmbedOpenPolicy::Local,
        resolve_visible_visual,
    )
}

/// Paint an [`EmbedKind::Image`] block with an explicit [`EmbedOpenPolicy`],
/// resolving the placeholder visual via `resolve_visible_visual` only when the
/// placeholder body intersects the active clip rectangle on screen.
#[allow(clippy::too_many_arguments)]
pub fn paint_image_embed_with_on_visible_and_policy(
    ui: &mut Ui,
    block_id: BlockId,
    embed: &Embed,
    max_width: f32,
    metrics: &ConversationMetrics,
    state: ImageEmbedPaintState,
    open_policy: EmbedOpenPolicy,
    resolve_visible_visual: impl FnOnce() -> PlaceholderVisual,
) -> ImageEmbedPaintOutput {
    let mut action = None;
    let mut body_visible = false;
    let mut resolve_visible_visual = Some(resolve_visible_visual);
    let box_size = state.box_size(embed);
    let (dims, byte_len, texture, failure) = match state {
        ImageEmbedPaintState::Placeholder { byte_len, .. } => (box_size, byte_len, None, None),
        ImageEmbedPaintState::Ready {
            texture_id,
            file_size,
            byte_len,
            ..
        } => (Some(file_size), byte_len, Some(texture_id), None),
        ImageEmbedPaintState::Failed { failure, .. } => (None, None, None, Some(failure)),
    };
    let caption_open = failure.is_none_or(ImageLoadFailure::allows_open).then_some(open_policy);

    let layout = image_embed_layout(box_size, dims, max_width, metrics);
    let card_r = style::scale_u8(EMBED_CARD_RADIUS, metrics.zoom);
    let radius = CornerRadius::same(card_r);
    let frame = Frame::new()
        .fill(theme::BG_ELEVATED())
        .stroke(Stroke::new(EMBED_FRAME_BORDER_WIDTH, theme::BORDER_SUBTLE()))
        .corner_radius(radius)
        .inner_margin(Margin::ZERO);

    let row = frame.show(ui, |ui| {
        ui.set_width(layout.card_width);
        ui.spacing_mut().item_spacing = Vec2::ZERO;

        let can_open_body = texture.is_some() && embed_open_disabled_reason(open_policy).is_none();
        let sense = if can_open_body { Sense::click() } else { Sense::hover() };
        let (body_rect, body_resp) = ui.allocate_exact_size(Vec2::new(layout.card_width, layout.body_height), sense);
        body_visible = ui.is_rect_visible(body_rect);

        if let Some(texture_id) = texture {
            if can_open_body {
                if exact_hovered(&body_resp, body_rect) {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if exact_clicked(&body_resp, body_rect) {
                    action = Some(ConversationAction::EmbedOpenRequested {
                        block_id,
                        asset: embed.asset.clone(),
                    });
                }
            }
            paint_picture_body(ui, body_rect, layout.fitted_size, card_r, texture_id);
        } else if let Some(failure) = failure {
            if body_visible {
                paint_centered_placeholder_caption(
                    ui,
                    body_rect,
                    embed_failure_label(failure).to_owned(),
                    12.5 * metrics.zoom,
                    layout.card_width,
                    metrics,
                );
            }
        } else if body_visible {
            let placeholder_visual = resolve_visible_visual
                .take()
                .map_or(PlaceholderVisual::Static, |resolve| resolve());
            paint_placeholder_body(
                ui,
                body_rect,
                embed,
                dims,
                layout.card_width,
                card_r,
                placeholder_visual,
                metrics,
            );
        }

        if let Some(cap_action) = paint_image_caption_bar(
            ui,
            block_id,
            embed,
            dims,
            byte_len,
            layout.card_width,
            layout.caption_height,
            metrics,
            caption_open,
        ) {
            action = Some(cap_action);
        }
    });
    let row_visible = ui.is_rect_visible(row.response.rect);

    ImageEmbedPaintOutput {
        action,
        body_visible,
        row_visible,
    }
}

/// Paint the picture in the middle of the body. A picture that fills the body gets the round
/// top corners of the card.
fn paint_picture_body(ui: &Ui, body_rect: Rect, fitted_size: Vec2, card_r: u8, texture_id: TextureId) {
    let img_rect = Rect::from_center_size(body_rect.center(), fitted_size);
    let fills_body =
        (img_rect.width() - body_rect.width()).abs() <= 1.5 && (img_rect.height() - body_rect.height()).abs() <= 1.5;
    let top_radius = if fills_body {
        CornerRadius {
            nw: card_r,
            ne: card_r,
            sw: 0,
            se: 0,
        }
    } else {
        CornerRadius::ZERO
    };
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    ui.painter()
        .add(RectShape::filled(img_rect, top_radius, Color32::WHITE).with_texture(texture_id, uv));
}

#[allow(clippy::too_many_arguments)]
fn paint_placeholder_body(
    ui: &Ui,
    body_rect: Rect,
    embed: &Embed,
    dims: Option<[u32; 2]>,
    inner_width: f32,
    card_r: u8,
    visual: PlaceholderVisual,
    metrics: &ConversationMetrics,
) {
    match visual {
        PlaceholderVisual::AntiFlashDelay => {}
        PlaceholderVisual::Loading { shimmer } => {
            let reduced_motion = ui.style().animation_time <= 0.0;
            let animate = shimmer && !reduced_motion;
            let now_secs = ui.input(|i| i.time);
            let top_radius = CornerRadius {
                nw: card_r,
                ne: card_r,
                sw: 0,
                se: 0,
            };
            ui.painter()
                .rect_filled(body_rect, top_radius, shimmer_fill(now_secs, !animate));
            let caption = loading_placeholder_caption(dims);
            paint_centered_placeholder_caption(ui, body_rect, caption, 12.0 * metrics.zoom, inner_width, metrics);
        }
        PlaceholderVisual::Static => {
            let raw_label = if embed.fallback.is_empty() {
                embed_file_name(embed.asset.as_str())
            } else {
                embed.fallback.as_str()
            };
            let label_text = sanitize_embed_display_text(raw_label, MAX_EMBED_DISPLAY_TEXT_CHARS);
            paint_centered_placeholder_caption(ui, body_rect, label_text, 12.5 * metrics.zoom, inner_width, metrics);
        }
    }
}

fn paint_centered_placeholder_caption(
    ui: &Ui,
    body_rect: Rect,
    text: String,
    font_size: f32,
    inner_width: f32,
    metrics: &ConversationMetrics,
) {
    let fg = theme::FG_SOFT();
    let clipped = ui.painter().with_clip_rect(body_rect.intersect(ui.clip_rect()));
    let galley = clipped.layout(
        text,
        FontId::proportional(font_size),
        fg,
        (inner_width - 24.0 * metrics.zoom).max(40.0),
    );
    clipped.galley(
        pos2(
            body_rect.center().x - galley.size().x * 0.5,
            body_rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        fg,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_image_caption_bar(
    ui: &mut Ui,
    block_id: BlockId,
    embed: &Embed,
    dims: Option<[u32; 2]>,
    byte_len: Option<u64>,
    inner_width: f32,
    cap_h: f32,
    metrics: &ConversationMetrics,
    open: Option<EmbedOpenPolicy>,
) -> Option<ConversationAction> {
    let mut action = None;
    let (cap_rect, _) = ui.allocate_exact_size(Vec2::new(inner_width, cap_h), Sense::empty());
    ui.painter().line_segment(
        [
            pos2(cap_rect.min.x, cap_rect.min.y),
            pos2(cap_rect.max.x, cap_rect.min.y),
        ],
        Stroke::new(EMBED_FRAME_BORDER_WIDTH, theme::BORDER_SUBTLE()),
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
    // **Open** takes its width first, so that a long name cannot push it out of the card.
    let font = FontId::monospace(10.5 * metrics.zoom);
    cap_ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if let Some(open_policy) = open
            && embed_open_button(ui, font.clone(), open_policy)
        {
            action = Some(ConversationAction::EmbedOpenRequested {
                block_id,
                asset: embed.asset.clone(),
            });
        }
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            paint_elided_mono_label(ui, &meta, ui.available_width(), &font, theme::FG_SOFT());
        });
    });
    action
}

/// Paint an embed of an unknown kind as a compact file row with its file name and **Open**.
pub fn paint_unknown_embed(
    ui: &mut Ui,
    block_id: BlockId,
    embed: &Embed,
    kind_name: &str,
    max_width: f32,
    metrics: &ConversationMetrics,
) -> Option<ConversationAction> {
    paint_unknown_embed_with_policy(
        ui,
        block_id,
        embed,
        kind_name,
        max_width,
        metrics,
        EmbedOpenPolicy::Local,
    )
}

/// Paint an embed of an unknown kind with an explicit [`EmbedOpenPolicy`].
pub fn paint_unknown_embed_with_policy(
    ui: &mut Ui,
    block_id: BlockId,
    embed: &Embed,
    _kind_name: &str,
    max_width: f32,
    metrics: &ConversationMetrics,
    open_policy: EmbedOpenPolicy,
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
        let file_name =
            sanitize_embed_display_text(embed_file_name(embed.asset.as_str()), MAX_EMBED_DISPLAY_TEXT_CHARS);
        let fallback = sanitize_embed_display_text(&embed.fallback, MAX_EMBED_DISPLAY_TEXT_CHARS);
        let label = if fallback.is_empty() || fallback == file_name {
            file_name
        } else {
            format!("{file_name} · {fallback}")
        };
        if paint_embed_name_row(ui, &label, None, Some(open_policy), 12.0 * metrics.zoom) {
            action = Some(ConversationAction::EmbedOpenRequested {
                block_id,
                asset: embed.asset.clone(),
            });
        }
    });
    action
}

/// Paint the name row of a file card or of a failure card: `name` on the left, `note`
/// immediately after it and, with `open`, **Open** on the right. **Open** and `note` take their
/// width first, so that a long name cannot push them out of the card. The name gets the width
/// that stays. Returns `true` when **Open** is clicked.
fn paint_embed_name_row(
    ui: &mut Ui,
    name: &str,
    note: Option<&str>,
    open: Option<EmbedOpenPolicy>,
    font_size: f32,
) -> bool {
    let mut clicked = false;
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(policy) = open {
                clicked = embed_open_button(ui, FontId::proportional(font_size), policy);
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let note = note.map(|note| {
                    let font = FontId::proportional(font_size);
                    ui.painter().layout_no_wrap(note.to_owned(), font, theme::FG_DIM())
                });
                let note_width = note.as_ref().map_or(0.0, |galley| galley.size().x);
                let name_width = (ui.available_width() - note_width).max(0.0);
                paint_elided_mono_label(ui, name, name_width, &FontId::monospace(font_size), theme::FG_SOFT());
                if let Some(note) = note {
                    ui.label(note);
                }
            });
        });
    });
    clicked
}

/// Paint `text` on one line in `max_width`. A text that does not fit ends with an ellipsis and
/// shows the full text on hover.
fn paint_elided_mono_label(ui: &mut Ui, text: &str, max_width: f32, font: &FontId, color: Color32) {
    let job = single_line_elide_job(text, max_width, font, color);
    let galley = ui.painter().layout_job(job);
    let elided = galley.elided;
    let (rect, response) = ui.allocate_exact_size(galley.size(), Sense::hover());
    let _ = paint_mono_galley(ui, rect.min, galley, color);
    if elided {
        let _ = response.on_hover_text(text);
    }
}

fn embed_open_button(ui: &mut Ui, font: FontId, policy: EmbedOpenPolicy) -> bool {
    match embed_open_disabled_reason(policy) {
        None => {
            let galley = ui.painter().layout_no_wrap("Open".to_owned(), font, theme::ACCENT());
            let (rect, response) = ui.allocate_exact_size(galley.size(), Sense::click());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Open"));
            if exact_hovered(&response, rect) {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            ui.painter().galley(rect.min, galley, theme::ACCENT());
            exact_clicked(&response, rect)
        }
        Some(reason) => {
            let color = theme::FG_DIM();
            let galley = ui.painter().layout_no_wrap("Open".to_owned(), font, color);
            let (rect, response) = ui.allocate_exact_size(galley.size(), Sense::hover());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, false, format!("Open: {reason}")));
            ui.painter().galley(rect.min, galley, color);
            let _ = response.on_hover_text(reason);
            false
        }
    }
}

/// Default embed painter that reserves aspect-correct space and displays fallback text.
#[derive(Clone, Copy, Debug, Default)]
pub struct PlaceholderEmbedPainter;

impl EmbedPainter for PlaceholderEmbedPainter {
    fn measure_embed_height(
        &self,
        ui: &mut Ui,
        embed: &Embed,
        max_width: f32,
        metrics: &ConversationMetrics,
    ) -> Option<f32> {
        if is_unfound_guess(embed, &|asset| self.known_image_size(asset)) {
            return Some(0.0);
        }
        Some(measure_default_embed_placeholder_height(ui, embed, max_width, metrics))
    }

    fn paint_embed(
        &mut self,
        ui: &mut Ui,
        block_id: BlockId,
        embed: &Embed,
        max_width: f32,
        metrics: &ConversationMetrics,
    ) -> Option<ConversationAction> {
        if is_unfound_guess(embed, &|asset| self.known_image_size(asset)) {
            return None;
        }
        paint_default_embed_placeholder(ui, block_id, embed, max_width, metrics)
    }
}

/// Embed painter for a mirrored panel whose picture requests cannot run yet
/// (for example an older home without `conversation-pictures-v1` or an unready
/// remote stream). Paints image embeds as the reserved box with the typed
/// reason instead of a bare resting placeholder.
#[derive(Clone, Copy, Debug)]
pub struct UnavailableEmbedPainter {
    reason: ImageLoadFailure,
    open_policy: EmbedOpenPolicy,
}

impl UnavailableEmbedPainter {
    #[must_use]
    pub const fn new(reason: ImageLoadFailure, open_policy: EmbedOpenPolicy) -> Self {
        Self { reason, open_policy }
    }
}

impl EmbedPainter for UnavailableEmbedPainter {
    fn measure_embed_height(
        &self,
        ui: &mut Ui,
        embed: &Embed,
        max_width: f32,
        metrics: &ConversationMetrics,
    ) -> Option<f32> {
        let height = match &embed.kind {
            EmbedKind::Image if is_unfound_guess(embed, &|asset| self.known_image_size(asset)) => 0.0,
            EmbedKind::Image => measure_image_embed_height(
                ui,
                embed,
                max_width,
                metrics,
                ImageEmbedPaintState::Failed {
                    failure: self.reason,
                    box_size: None,
                },
            ),
            EmbedKind::Other(kind_name) => measure_unknown_embed_height(ui, embed, kind_name, max_width, metrics),
        };
        Some(height)
    }

    fn paint_embed(
        &mut self,
        ui: &mut Ui,
        block_id: BlockId,
        embed: &Embed,
        max_width: f32,
        metrics: &ConversationMetrics,
    ) -> Option<ConversationAction> {
        match &embed.kind {
            EmbedKind::Image if is_unfound_guess(embed, &|asset| self.known_image_size(asset)) => None,
            EmbedKind::Image => paint_image_embed_with_policy(
                ui,
                block_id,
                embed,
                max_width,
                metrics,
                ImageEmbedPaintState::Failed {
                    failure: self.reason,
                    box_size: None,
                },
                self.open_policy,
            ),
            EmbedKind::Other(kind_name) => {
                paint_unknown_embed_with_policy(ui, block_id, embed, kind_name, max_width, metrics, self.open_policy)
            }
        }
    }
}
