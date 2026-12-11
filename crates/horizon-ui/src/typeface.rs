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

use egui::epaint::text::VariationCoords;
use egui::text::TextFormat;
use egui::{Color32, FontId};

/// A weight of the interface, and the `wght` coordinate that draws it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Weight {
    /// Body text and secondary lines.
    Regular,
    /// Detail values and medium-emphasis controls.
    Medium,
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
            Self::Medium => 500.0,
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

/// The text format of `font` in `color` at `weight`, with the `opsz` axis set
/// from the font size (clamped to the bundled UI face's 14 to 32 range).
pub(crate) fn format_optical(font: &FontId, color: Color32, weight: Weight) -> TextFormat {
    TextFormat {
        font_id: font.clone(),
        color,
        coords: VariationCoords::new([(b"wght", weight.wght()), (b"opsz", font.size.clamp(14.0, 32.0))]),
        ..TextFormat::default()
    }
}

#[derive(Clone)]
struct FontAtlasSentinel {
    pass_nr: u64,
    galley: Arc<egui::Galley>,
}

/// Return a generation counter for the fonts of `ctx`. It advances when the
/// font atlas or the galley cache of any viewport is reset (a theme switch
/// that changes `TextOptions`, `set_fonts` / `add_font`, atlas fill above 80%,
/// or a `pixels_per_point` change).
///
/// The counter belongs to the context, not to one viewport: the root window
/// and the detached windows share their text caches, so a counter for each
/// viewport would make those caches clear on every frame.
///
/// Each viewport checks at most once per egui pass, with a 1-character
/// sentinel in epaint's `GalleyCache`. The previous sentinel stays alive
/// across the lookup, so `Arc::ptr_eq` cannot match a newly allocated galley.
#[must_use]
pub(crate) fn font_atlas_epoch(ctx: &egui::Context) -> u64 {
    let pass_nr = ctx.cumulative_pass_nr();
    let epoch_id = egui::Id::unique("horizon_font_atlas_epoch");
    let sentinel_id = epoch_id.with(ctx.viewport_id());

    let epoch = ctx.data(|data| data.get_temp::<u64>(epoch_id)).unwrap_or(0);
    let previous = ctx.data(|data| data.get_temp::<FontAtlasSentinel>(sentinel_id));
    if let Some(sentinel) = &previous
        && sentinel.pass_nr == pass_nr
    {
        return epoch;
    }

    let fresh = ctx.fonts_mut(|fonts| fonts.layout_no_wrap("a".to_owned(), FontId::proportional(10.0), Color32::WHITE));
    let unchanged = previous
        .as_ref()
        .is_some_and(|sentinel| Arc::ptr_eq(&sentinel.galley, &fresh));
    let epoch = if unchanged { epoch } else { epoch + 1 };

    ctx.data_mut(|data| {
        data.insert_temp(epoch_id, epoch);
        data.insert_temp(sentinel_id, FontAtlasSentinel { pass_nr, galley: fresh });
    });
    epoch
}

#[cfg(test)]
mod tests {
    use egui::epaint::text::VariationCoords;
    use egui::text::{LayoutJob, TextFormat};
    use egui::{Color32, FontId};

    use super::{Weight, format, format_optical};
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
        let wghts: Vec<f32> = [
            Weight::Regular,
            Weight::Medium,
            Weight::Semibold,
            Weight::Bold,
            Weight::Black,
        ]
        .iter()
        .map(|weight| weight.wght())
        .collect();
        assert_eq!(wghts, vec![400.0, 500.0, 600.0, 650.0, 700.0]);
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
    fn format_optical_sets_wght_and_clamped_opsz() {
        for (size, expected_opsz) in [(10.0, 14.0), (14.0, 14.0), (27.0, 27.0), (48.0, 32.0)] {
            let fmt = format_optical(&FontId::proportional(size), Color32::WHITE, Weight::Bold);
            let axes = fmt.coords.as_ref();
            assert_eq!(axes.len(), 2);
            assert_eq!(&axes[0].0.to_be_bytes(), b"wght");
            assert!((axes[0].1 - Weight::Bold.wght()).abs() < f32::EPSILON);
            assert_eq!(&axes[1].0.to_be_bytes(), b"opsz");
            assert!((axes[1].1 - expected_opsz).abs() < f32::EPSILON);
        }
    }

    /// Two coordinates (`wght` and `opsz`) in one `VariationCoords` both reach
    /// the rasteriser: `opsz` 14 and `opsz` 32 at the same size and weight draw
    /// different glyph pictures in the atlas.
    #[test]
    fn a_different_optical_size_draws_other_glyph_pictures() {
        let ctx = egui::Context::default();
        ctx.set_fonts(configure_fonts());

        let layout_with_opsz = |opsz: f32| -> std::sync::Arc<egui::Galley> {
            let fmt = TextFormat {
                font_id: FontId::proportional(24.0),
                color: Color32::WHITE,
                coords: VariationCoords::new([(b"wght", Weight::Bold.wght()), (b"opsz", opsz)]),
                ..TextFormat::default()
            };
            let job = LayoutJob::single_section("Hamburgefonstiv".to_owned(), fmt);
            let mut galley = None;
            let _ = ctx
                .run_ui(egui::RawInput::default(), |ui| {
                    galley = Some(ui.painter().layout_job(job.clone()));
                })
                .discard_textures();
            galley.expect("one frame")
        };

        let text_opsz = layout_with_opsz(14.0);
        let display_opsz = layout_with_opsz(32.0);

        let text_picture = text_opsz.rows[0].row.glyphs[1].uv_rect;
        let display_picture = display_opsz.rows[0].row.glyphs[1].uv_rect;
        assert_ne!(
            text_picture.min, display_picture.min,
            "the two optical sizes should be rasterised apart, not share one atlas slot"
        );
        let text_ink = text_opsz.rows[0].visuals.mesh_bounds;
        let display_ink = display_opsz.rows[0].visuals.mesh_bounds;
        assert_ne!(
            text_ink, display_ink,
            "opsz 14 and opsz 32 should produce different glyph geometry: {text_ink:?} vs {display_ink:?}"
        );
    }

    #[test]
    fn font_atlas_epoch_is_shared_by_the_viewports_of_one_context() {
        let ctx = egui::Context::default();
        ctx.set_fonts(configure_fonts());
        let detached = egui::ViewportId::from_hash_of("detached workspace");
        let sample = |viewport_id: egui::ViewportId| -> u64 {
            let mut epoch = 0;
            let input = egui::RawInput {
                viewport_id,
                viewports: std::iter::once((viewport_id, egui::ViewportInfo::default())).collect(),
                ..Default::default()
            };
            let _ = ctx
                .run_ui(input, |ui| {
                    epoch = super::font_atlas_epoch(ui.ctx());
                })
                .discard_textures();
            epoch
        };

        // The first pass of each viewport has no sentinel to compare with.
        let _ = sample(egui::ViewportId::ROOT);
        let settled = sample(detached);
        for _ in 0..3 {
            assert_eq!(sample(egui::ViewportId::ROOT), settled);
            assert_eq!(sample(detached), settled);
        }

        ctx.set_fonts(egui::FontDefinitions::default());
        let after_reset = sample(detached);
        assert_ne!(
            after_reset, settled,
            "a reset seen in one viewport advances the shared epoch"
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
