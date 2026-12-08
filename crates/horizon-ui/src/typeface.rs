//! The weights of the text of the interface.
//!
//! The bundled Inter is one variable face: a single file carries every weight,
//! and the rasteriser draws a weight only when the layout asks for its `wght`
//! coordinate. [`Weight`] is the one place that names the weights of the
//! mockups and the coordinate of each, so no call site writes a raw number.
//!
//! `egui::RichText::strong` is not a weight in this toolkit version: it paints
//! the same glyphs in the strong colour of the visuals. Text that must look
//! heavier goes through [`format`] instead.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use egui::epaint::text::VariationCoords;
use egui::text::TextFormat;
use egui::{Color32, FontId};

/// A weight of the interface, and the `wght` coordinate that draws it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Weight {
    /// Body text and secondary lines.
    Regular,
    /// A row title, a primary button label and a focused title bar.
    Semibold,
    /// The heading of a card and the title of a tile.
    Bold,
    /// The heading of the first start page, and a caption.
    Black,
}

impl Weight {
    /// The `wght` axis value of this weight.
    pub(crate) const fn wght(self) -> f32 {
        match self {
            Self::Regular => 400.0,
            Self::Semibold => 600.0,
            Self::Bold => 650.0,
            Self::Black => 700.0,
        }
    }

    /// The variation coordinates that ask a variable face for this weight.
    pub(crate) fn coords(self) -> VariationCoords {
        VariationCoords::new([(b"wght", self.wght())])
    }
}

/// The text format of `font` in `color` at `weight`.
pub(crate) fn format(font: &FontId, color: Color32, weight: Weight) -> TextFormat {
    TextFormat {
        font_id: font.clone(),
        color,
        coords: weight.coords(),
        ..TextFormat::default()
    }
}

#[derive(Clone)]
struct FontAtlasEpochState {
    pass_nr: u64,
    epoch: u64,
    sentinel: Arc<egui::Galley>,
}

static NEXT_FONT_ATLAS_EPOCH: AtomicU64 = AtomicU64::new(1);

/// Return a generation counter that advances whenever `ctx`'s font atlas or
/// viewport galley cache is reset (theme switch changing `TextOptions`,
/// `set_fonts` / `add_font`, atlas fill above 80%, or `pixels_per_point` change).
///
/// Checked at most once per egui pass via a 1-character sentinel in epaint's
/// `GalleyCache`. Holding the previous sentinel `Arc<Galley>` alive across the
/// lookup guarantees `Arc::ptr_eq` cannot collide with a newly allocated galley.
#[must_use]
pub(crate) fn font_atlas_epoch(ctx: &egui::Context) -> u64 {
    let pass_nr = ctx.cumulative_pass_nr();
    let id = egui::Id::unique("horizon_font_atlas_epoch").with(ctx.viewport_id());

    let previous = ctx.data(|data| data.get_temp::<FontAtlasEpochState>(id));
    if let Some(state) = &previous
        && state.pass_nr == pass_nr
    {
        return state.epoch;
    }

    let fresh = ctx.fonts_mut(|fonts| fonts.layout_no_wrap("a".to_owned(), FontId::proportional(10.0), Color32::WHITE));
    let epoch = match &previous {
        Some(state) if Arc::ptr_eq(&state.sentinel, &fresh) => state.epoch,
        _ => NEXT_FONT_ATLAS_EPOCH.fetch_add(1, Ordering::Relaxed),
    };

    ctx.data_mut(|data| {
        data.insert_temp(
            id,
            FontAtlasEpochState {
                pass_nr,
                epoch,
                sentinel: fresh,
            },
        );
    });
    epoch
}

#[cfg(test)]
mod tests {
    use egui::text::LayoutJob;
    use egui::{Color32, FontId};

    use super::{Weight, format};
    use crate::app::bootstrap::configure_fonts;
    use crate::test_egui::DiscardTextures as _;

    /// Lay `text` out at `weight` in the bundled Inter.
    fn layout(ctx: &egui::Context, text: &str, weight: Weight) -> std::sync::Arc<egui::Galley> {
        let job = LayoutJob::single_section(
            text.to_owned(),
            format(&FontId::proportional(16.0), Color32::WHITE, weight),
        );
        let mut galley = None;
        let _ = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                galley = Some(ui.painter().layout_job(job.clone()));
            })
            .discard_textures();
        galley.expect("one frame")
    }

    #[test]
    fn every_weight_has_its_own_wght_coordinate() {
        let wghts: Vec<f32> = [Weight::Regular, Weight::Semibold, Weight::Bold, Weight::Black]
            .iter()
            .map(|weight| weight.wght())
            .collect();
        assert_eq!(wghts, vec![400.0, 600.0, 650.0, 700.0]);
        let coords = Weight::Semibold.coords();
        let axes = coords.as_ref();
        assert_eq!(axes.len(), 1);
        assert_eq!(&axes[0].0.to_be_bytes(), b"wght");
        assert!((axes[0].1 - 600.0).abs() < f32::EPSILON);
    }

    /// The weight reaches the rasteriser, and not only the layout: the two
    /// galleys cover a different amount of ink and use different glyph
    /// pictures of the atlas.
    #[test]
    fn a_heavier_weight_draws_other_glyph_pictures() {
        let ctx = egui::Context::default();
        ctx.set_fonts(configure_fonts());
        let regular = layout(&ctx, "Hamburgefonstiv", Weight::Regular);
        let bold = layout(&ctx, "Hamburgefonstiv", Weight::Black);

        let regular_ink = regular.rows[0].visuals.mesh_bounds;
        let bold_ink = bold.rows[0].visuals.mesh_bounds;
        assert!(
            bold_ink.width() > regular_ink.width() + 0.5,
            "the bold glyphs should cover more width: {} against {}",
            bold_ink.width(),
            regular_ink.width()
        );
        let regular_picture = regular.rows[0].row.glyphs[1].uv_rect;
        let bold_picture = bold.rows[0].row.glyphs[1].uv_rect;
        assert_ne!(
            regular_picture.min, bold_picture.min,
            "the two weights should be rasterised apart, not share one atlas slot"
        );
    }

    #[test]
    fn font_atlas_epoch_stays_stable_across_steady_passes_and_advances_on_reset() {
        let ctx = egui::Context::default();
        ctx.set_fonts(configure_fonts());
        ctx.set_theme(egui::Theme::Dark);

        let sample = |ctx: &egui::Context| -> u64 {
            let mut epoch = 0;
            let _ = ctx
                .run_ui(egui::RawInput::default(), |ui| {
                    epoch = super::font_atlas_epoch(ui.ctx());
                })
                .discard_textures();
            epoch
        };

        let first = sample(&ctx);
        let second = sample(&ctx);
        assert_eq!(first, second, "steady frames must keep the same atlas epoch");

        ctx.set_fonts(egui::FontDefinitions::default());
        let after_set_fonts = sample(&ctx);
        assert_ne!(
            after_set_fonts, second,
            "replacing font definitions must advance the atlas epoch"
        );
        assert_eq!(
            sample(&ctx),
            after_set_fonts,
            "steady frames after set_fonts must stay on the new epoch"
        );

        ctx.set_theme(egui::Theme::Light);
        let after_theme_switch = sample(&ctx);
        assert_ne!(
            after_theme_switch, after_set_fonts,
            "switching Dark to Light changes TextOptions and rebuilds the font atlas"
        );
    }
}
