//! Staged attachment tile tray, total cache-state-to-visual mapping, and
//! click-target split between tile preview and remove button.

use egui::epaint::RectShape;
use egui::{Color32, CornerRadius, CursorIcon, FontId, Rect, Sense, Stroke, StrokeKind, TextureId, Ui, pos2, vec2};
use horizon_conversation::{ComposerAction, ComposerAttachment};

use super::paint::{TILE_GAP, TILE_RADIUS, TILE_SIZE, paint_cross_icon};
use crate::theme;

/// Cache state for one composer attachment tile, supplied by the host from the
/// shared conversation image cache.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachmentTileCacheState {
    /// Non-picture file (for example a PDF or plain text file).
    NotImage,
    /// Picture is queued, probing, decoding, awaiting upload, or waiting for budget.
    Loading,
    /// Picture thumbnail is decoded and uploaded as a GPU texture.
    Ready { texture_id: TextureId, size: [u32; 2] },
    /// Picture could not be resolved or decoded.
    Failed,
}

/// Visual content drawn inside one fixed-size composer attachment tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachmentTileVisual {
    /// Decoded picture thumbnail cropped to fill the rounded tile.
    Thumbnail { texture_id: TextureId, size: [u32; 2] },
    /// Static picture placeholder icon shown while loading or after a decode failure.
    PictureIcon,
    /// Uppercase file-extension label for non-picture attachments.
    FileLabel,
}

/// Single total function mapping an attachment's cache state to its tile visual.
#[must_use]
pub const fn tile_visual_for(state: AttachmentTileCacheState) -> AttachmentTileVisual {
    match state {
        AttachmentTileCacheState::Ready { texture_id, size } => AttachmentTileVisual::Thumbnail { texture_id, size },
        AttachmentTileCacheState::Loading | AttachmentTileCacheState::Failed => AttachmentTileVisual::PictureIcon,
        AttachmentTileCacheState::NotImage => AttachmentTileVisual::FileLabel,
    }
}

/// Compute aspect-fill (center-crop) UV coordinates for drawing a picture of
/// `size` pixels inside a square tile without distortion.
#[must_use]
pub fn cover_uv(size: [u32; 2]) -> Rect {
    let [w, h] = size;
    if w == 0 || h == 0 || w == h {
        return Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    }
    #[expect(clippy::cast_precision_loss, reason = "thumbnail sides are at most 4096 pixels")]
    let (wf, hf) = (w as f32, h as f32);
    if w > h {
        let keep = hf / wf;
        let pad = (1.0 - keep) * 0.5;
        Rect::from_min_max(pos2(pad, 0.0), pos2(1.0 - pad, 1.0))
    } else {
        let keep = wf / hf;
        let pad = (1.0 - keep) * 0.5;
        Rect::from_min_max(pos2(0.0, pad), pos2(1.0, 1.0 - pad))
    }
}

/// Hit rectangle of the remove button inside one attachment tile.
#[must_use]
pub fn attachment_remove_rect(tile_rect: Rect) -> Rect {
    Rect::from_min_size(pos2(tile_rect.right() - 18.0, tile_rect.top() + 3.0), vec2(15.0, 15.0))
}

/// Outcome of rendering the attachment tile tray for one frame.
#[derive(Default)]
pub(super) struct AttachmentTrayResult {
    /// Index of the image attachment tile clicked for full preview, if any.
    pub(super) preview_index: Option<usize>,
    #[cfg(test)]
    pub(super) tile_rects: Vec<Rect>,
    #[cfg(test)]
    pub(super) remove_rects: Vec<Option<Rect>>,
}

/// Render the staged attachment tiles tray in fixed-column rows matching
/// [`super::focus_height::attachment_tray_layout`].
pub(super) fn show_attachment_tiles(
    ui: &mut Ui,
    attachments: &[ComposerAttachment],
    thumbs: &[AttachmentTileCacheState],
    columns: usize,
    enabled: bool,
    actions: &mut Vec<ComposerAction>,
) -> AttachmentTrayResult {
    let mut result = AttachmentTrayResult::default();
    if attachments.is_empty() {
        return result;
    }

    let cols = columns.max(1);
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing = vec2(TILE_GAP, TILE_GAP);
        for (row_idx, row) in attachments.chunks(cols).enumerate() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = vec2(TILE_GAP, TILE_GAP);
                for (col_idx, item) in row.iter().enumerate() {
                    let index = row_idx * cols + col_idx;
                    let cache_state = if item.is_image {
                        thumbs.get(index).copied().unwrap_or(AttachmentTileCacheState::Loading)
                    } else {
                        AttachmentTileCacheState::NotImage
                    };
                    let tile = show_attachment_tile(ui, index, item, cache_state, enabled);
                    #[cfg(test)]
                    {
                        result.tile_rects.push(tile.tile_rect);
                        result.remove_rects.push(tile.remove_rect);
                    }
                    if tile.removed {
                        actions.push(ComposerAction::RemoveAttachment { index });
                    } else if tile.preview_clicked && result.preview_index.is_none() {
                        result.preview_index = Some(index);
                    }
                }
            });
        }
    });
    result
}

pub(super) struct SingleTileOutcome {
    pub(super) removed: bool,
    pub(super) preview_clicked: bool,
    #[cfg(test)]
    pub(super) tile_rect: Rect,
    #[cfg(test)]
    pub(super) remove_rect: Option<Rect>,
}

pub(super) fn show_attachment_tile(
    ui: &mut Ui,
    index: usize,
    item: &ComposerAttachment,
    cache_state: AttachmentTileCacheState,
    enabled: bool,
) -> SingleTileOutcome {
    let can_preview = item.is_image && item.upload_percent.is_none();
    // `Sense::CLICK` is pointer-clickable without adding a Tab keyboard focus stop.
    let tile_sense = if can_preview { Sense::CLICK } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(TILE_SIZE, TILE_SIZE), tile_sense);
    let mut removed = false;
    let mut rm_hovered = false;
    let mut rm_rect_out = None;

    if ui.is_rect_visible(rect) {
        let visual = tile_visual_for(cache_state);
        let painter = ui.painter();
        let fill = if item.is_image {
            theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.18)
        } else {
            theme::PANEL_BG_ALT()
        };
        painter.rect_filled(rect, CornerRadius::same(TILE_RADIUS), fill);

        match visual {
            AttachmentTileVisual::Thumbnail { texture_id, size } => {
                painter.add(
                    RectShape::filled(rect, CornerRadius::same(TILE_RADIUS), Color32::WHITE)
                        .with_texture(texture_id, cover_uv(size)),
                );
            }
            AttachmentTileVisual::PictureIcon => paint_image_placeholder(painter, rect),
            AttachmentTileVisual::FileLabel => paint_file_tile_label(painter, rect, &item.name),
        }

        painter.rect_stroke(
            rect,
            CornerRadius::same(TILE_RADIUS),
            Stroke::new(1.0, theme::BORDER_SUBTLE()),
            StrokeKind::Inside,
        );

        if let Some(percent) = item.upload_percent {
            let track = Rect::from_min_max(
                pos2(rect.left() + 5.0, rect.bottom() - 8.0),
                pos2(rect.right() - 5.0, rect.bottom() - 5.0),
            );
            painter.rect_filled(track, CornerRadius::same(2), Color32::from_black_alpha(90));
            let frac = f32::from(percent.min(100)) / 100.0;
            let fill_rect = Rect::from_min_size(track.min, vec2(track.width() * frac, track.height()));
            painter.rect_filled(fill_rect, CornerRadius::same(2), theme::ACCENT());
        } else if enabled {
            let rm_rect = attachment_remove_rect(rect);
            rm_rect_out = Some(rm_rect);
            let rm_resp = ui.interact(rm_rect, ui.scope_id().with(("rm", index, &item.name)), Sense::click());
            rm_hovered = rm_resp.hovered();
            let bg = if rm_hovered {
                Color32::from_black_alpha(190)
            } else {
                Color32::from_black_alpha(140)
            };
            painter.circle_filled(rm_rect.center(), 7.5, bg);
            paint_cross_icon(painter, rm_rect.center(), 3.2, Color32::WHITE);
            if rm_resp.clicked() {
                removed = true;
            }
            rm_resp.on_hover_text("Remove attachment");
        }
    }

    if can_preview && response.hovered() && !rm_hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let pointer_in_remove =
        rm_rect_out.is_some_and(|rm_rect| response.interact_pointer_pos().is_some_and(|pos| rm_rect.contains(pos)));
    let preview_clicked = can_preview && !removed && !pointer_in_remove && response.clicked();

    response.on_hover_text(&item.name);
    SingleTileOutcome {
        removed,
        preview_clicked,
        #[cfg(test)]
        tile_rect: rect,
        #[cfg(test)]
        remove_rect: rm_rect_out,
    }
}

fn paint_image_placeholder(painter: &egui::Painter, rect: Rect) {
    let center = rect.center();
    let stroke = Stroke::new(1.4, theme::FG_SOFT());
    let frame = Rect::from_center_size(center, vec2(22.0, 18.0));
    painter.rect_stroke(frame, CornerRadius::same(3), stroke, StrokeKind::Inside);
    painter.circle_filled(pos2(frame.left() + 6.5, frame.top() + 5.5), 2.0, theme::FG_SOFT());
    painter.line_segment(
        [
            pos2(frame.left() + 3.0, frame.bottom() - 3.0),
            pos2(frame.center().x - 1.0, frame.center().y),
        ],
        stroke,
    );
    painter.line_segment(
        [
            pos2(frame.center().x - 1.0, frame.center().y),
            pos2(frame.right() - 3.0, frame.bottom() - 3.0),
        ],
        stroke,
    );
}

fn paint_file_tile_label(painter: &egui::Painter, rect: Rect, name: &str) {
    let ext = name
        .rsplit('.')
        .next()
        .filter(|e| *e != name && e.len() <= 4)
        .unwrap_or("FILE")
        .to_ascii_uppercase();
    let galley = painter.layout_no_wrap(ext, FontId::proportional(9.5), theme::FG_SOFT());
    painter.galley(
        pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        theme::FG_SOFT(),
    );
}
