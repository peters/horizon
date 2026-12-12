//! Text layout of the turn outline: the cache key of a galley, the geometry that
//! the rows of one frame share, and the layout of the header and of one row.

use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Color32, FontId, Ui};

use crate::theme::ResolvedTheme;
use crate::typeface::{self, Weight};

use super::super::style::muted_text;
use super::OUTLINE_HEADER_LABEL;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct OutlineGalleyKey {
    pub(super) width_bits: u32,
    pub(super) font_size_bits: u32,
    pub(super) theme: ResolvedTheme,
    pub(super) pixels_per_point_bits: u32,
    pub(super) atlas_epoch: u64,
}

impl OutlineGalleyKey {
    pub(super) fn new(
        width: f32,
        font_size: f32,
        theme: ResolvedTheme,
        pixels_per_point: f32,
        atlas_epoch: u64,
    ) -> Self {
        Self {
            width_bits: width.to_bits(),
            font_size_bits: font_size.to_bits(),
            theme,
            pixels_per_point_bits: pixels_per_point.to_bits(),
            atlas_epoch,
        }
    }
}

pub(super) struct CachedOutlineGalley {
    pub(super) key: OutlineGalleyKey,
    pub(super) galley: Arc<egui::Galley>,
}

/// Text geometry that all outline rows of one frame share.
pub(super) struct RowSpec {
    pub(super) key: OutlineGalleyKey,
    pub(super) text_width: f32,
    pub(super) font_size: f32,
    pub(super) line_height: f32,
    pub(super) gap: f32,
    pub(super) text_inset: f32,
}

pub(super) fn layout_header_galley(ui: &Ui, font_size: f32, resolved_theme: ResolvedTheme) -> Arc<egui::Galley> {
    let font = FontId::proportional(font_size);
    let job = LayoutJob::single_section(
        OUTLINE_HEADER_LABEL.to_owned(),
        typeface::format(&font, muted_text(resolved_theme), Weight::Medium),
    );
    ui.painter().layout_job(job)
}

pub(super) fn layout_outline_row_galley(ui: &Ui, text: &str, spec: &RowSpec) -> Arc<egui::Galley> {
    let font = FontId::proportional(spec.font_size);
    let mut format = TextFormat::simple(font, Color32::PLACEHOLDER);
    format.line_height = Some(spec.line_height);
    let mut job = LayoutJob::single_section(text.to_owned(), format);
    job.wrap = TextWrapping {
        max_width: spec.text_width,
        max_rows: 2,
        break_anywhere: false,
        overflow_character: Some('…'),
    };
    ui.painter().layout_job(job)
}
