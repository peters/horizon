//! Cached QR Code texture and dark-on-light painting for Home pairing links.

use std::fmt;

use egui::{
    Color32, ColorImage, Context, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, TextureHandle,
    TextureOptions, Ui, Vec2,
};
use horizon_core::sync::PairingQrMatrix;
use zeroize::Zeroizing;

use crate::theme;

/// Minimum on-screen square dimension for the pairing QR code (including quiet zone).
pub(in crate::app::sync) const MIN_PAIRING_QR_PX: f32 = 180.0;
const QR_FRAME_PAD_PX: f32 = 2.0;

#[derive(Default)]
pub(in crate::app::sync) struct PairingQrCache {
    cached_link: Option<Zeroizing<String>>,
    texture: Option<TextureHandle>,
    total_modules: usize,
}

impl fmt::Debug for PairingQrCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingQrCache")
            .field("cached_link", &self.cached_link.as_ref().map(|_| "[REDACTED]"))
            .field("texture", &self.texture.is_some())
            .field("total_modules", &self.total_modules)
            .finish()
    }
}

impl PairingQrCache {
    #[cfg(test)]
    #[must_use]
    pub(in crate::app::sync) fn is_empty(&self) -> bool {
        self.cached_link.is_none() && self.texture.is_none()
    }

    #[cfg(test)]
    #[must_use]
    pub(in crate::app::sync) fn texture_id(&self) -> Option<egui::TextureId> {
        self.texture.as_ref().map(TextureHandle::id)
    }

    pub(in crate::app::sync) fn clear(&mut self) {
        self.cached_link = None;
        self.texture = None;
        self.total_modules = 0;
    }

    pub(in crate::app::sync) fn ensure_texture(
        &mut self,
        ctx: &Context,
        link: &str,
        matrix: &PairingQrMatrix,
    ) -> TextureHandle {
        let same_link = self
            .cached_link
            .as_deref()
            .is_some_and(|cached| cached.as_str() == link);
        if same_link && let Some(handle) = &self.texture {
            return handle.clone();
        }
        let image = build_qr_color_image(matrix);
        let handle = ctx.load_texture("sync_pairing_qr", image, TextureOptions::NEAREST);
        self.cached_link = Some(Zeroizing::new(link.to_owned()));
        self.total_modules = matrix.total_size();
        self.texture = Some(handle.clone());
        handle
    }
}

#[must_use]
pub(in crate::app::sync) fn qr_display_px(total_modules: usize, max_width: f32) -> f32 {
    if total_modules == 0 {
        return MIN_PAIRING_QR_PX;
    }
    let usable_width = (max_width - QR_FRAME_PAD_PX * 2.0).max(MIN_PAIRING_QR_PX);
    #[allow(clippy::cast_precision_loss)]
    let mods = total_modules as f32;
    let module_px = (MIN_PAIRING_QR_PX / mods).ceil().max(1.0);
    let ideal = module_px * mods;
    if ideal <= usable_width {
        ideal
    } else {
        let fit_scale = (usable_width / mods).floor().max(1.0);
        (fit_scale * mods).max(MIN_PAIRING_QR_PX.min(usable_width))
    }
}

fn build_qr_color_image(matrix: &PairingQrMatrix) -> ColorImage {
    let side = matrix.total_size();
    let mut pixels = Vec::with_capacity(side * side);
    for y in 0..side {
        for x in 0..side {
            let color = if matrix.is_dark_with_quiet_zone(x, y) {
                Color32::BLACK
            } else {
                Color32::WHITE
            };
            pixels.push(color);
        }
    }
    ColorImage::new([side, side], pixels)
}

pub(super) fn paint_pairing_qr(
    ui: &mut Ui,
    ctx: &Context,
    cache: &mut PairingQrCache,
    link: &str,
    matrix: &PairingQrMatrix,
) {
    let display_px = qr_display_px(matrix.total_size(), ui.available_width());
    let tex = cache.ensure_texture(ctx, link, matrix);
    let outer_px = display_px + QR_FRAME_PAD_PX * 2.0;

    ui.vertical_centered(|ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.label(
            RichText::new("Scan with Horizon on iPhone")
                .size(12.0)
                .strong()
                .color(theme::FG_SOFT()),
        );
        let (alloc, resp) = ui.allocate_exact_size(Vec2::splat(outer_px), Sense::hover());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, "Pairing QR code"));
        let outer_rect = Rect::from_min_size(alloc.min.round(), Vec2::splat(outer_px));
        let qr_rect = outer_rect.shrink(QR_FRAME_PAD_PX);
        let p = ui.painter();
        p.rect_filled(outer_rect, CornerRadius::same(8), Color32::WHITE);
        p.image(
            tex.id(),
            qr_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
        p.rect_stroke(
            outer_rect,
            CornerRadius::same(8),
            Stroke::new(1.0, theme::BORDER_SUBTLE()),
            StrokeKind::Inside,
        );
    });
}
