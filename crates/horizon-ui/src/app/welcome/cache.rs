//! What the first start page remembers between frames: where its parts stand.
//!
//! The page of four tiles is measured once per width, canvas height, theme,
//! pickup row count, and shortcut row count. Wrapped text layout runs only when
//! one of those inputs changes.

use egui::Painter;

use super::art;
use super::home_card;
use super::layout::{ROW_GAP, tile_width, welcome_columns};
use super::pickup;
use super::tiles::WelcomeTile;
use super::{
    ACTION_FONT, ACTION_LINE_HEIGHT, HEADING_BLOCK_GAP, HEADING_FONT, HEADING_GAP, HEADING_LINE_HEIGHT,
    HEADING_MAX_WIDTH, LEAD_FONT, PAGE_PAD_TOP, SENTENCE_FONT, SENTENCE_LINE_HEIGHT, SHORTCUT_ROW, SHORTCUTS_FONT,
    SHORTCUTS_GAP, TILE_INNER_GAP, TILE_PAD, TITLE_FONT, TITLE_LINE_HEIGHT, tile_title_job,
};
use crate::theme;
use crate::typeface::Weight;

/// What the page remembers, so a still page lays nothing out again.
#[derive(Default)]
pub(in crate::app) struct WelcomeCache {
    key: Option<WelcomeKey>,
    metrics: Option<WelcomeMetrics>,
    #[cfg(test)]
    layouts: usize,
}

impl WelcomeCache {
    /// The metrics of the page for `width`, `pickup_rows` rows of the section,
    /// `foot_rows` rows of shortcuts, a canvas `canvas_height` tall, and
    /// whether local home mode is active.
    pub(in crate::app) fn metrics(
        &mut self,
        painter: &Painter,
        width: f32,
        pickup_rows: usize,
        foot_rows: usize,
        canvas_height: f32,
        home_active: bool,
    ) -> WelcomeMetrics {
        let key = WelcomeKey {
            width: width.to_bits(),
            canvas: canvas_height.to_bits(),
            theme: theme::current_theme(),
            pickup_rows,
            foot_rows,
            home_active,
        };
        if self.key != Some(key) {
            self.key = Some(key);
            self.metrics = None;
        }
        if let Some(metrics) = self.metrics {
            return metrics;
        }
        #[cfg(test)]
        {
            self.layouts += 1;
        }
        let metrics = WelcomeMetrics::measure(painter, width, pickup_rows, foot_rows, canvas_height, home_active);
        self.metrics = Some(metrics);
        metrics
    }

    #[cfg(test)]
    pub(in crate::app) fn layouts(&self) -> usize {
        self.layouts
    }
}

fn fits(canvas_height: f32, block_height: f32) -> bool {
    canvas_height >= block_height + 2.0 * f32::from(PAGE_PAD_TOP)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WelcomeKey {
    width: u32,
    canvas: u32,
    theme: theme::ResolvedTheme,
    pickup_rows: usize,
    foot_rows: usize,
    home_active: bool,
}

/// Where every part of the page stands, for one width and one theme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::app) struct WelcomeMetrics {
    pub(in crate::app) columns: usize,
    pub(in crate::app) tile_width: f32,
    pub(in crate::app) tile_height: f32,
    pub(in crate::app) title_band: f32,
    pub(in crate::app) sentence_band: f32,
    pub(in crate::app) heading_height: f32,
    pub(in crate::app) lead_height: f32,
    pub(in crate::app) home_card_height: f32,
    pub(in crate::app) pickup_height: f32,
    pub(in crate::app) art_height: f32,
    pub(in crate::app) block_height: f32,
}

impl WelcomeMetrics {
    fn measure(
        painter: &Painter,
        width: f32,
        pickup_rows: usize,
        foot_rows: usize,
        canvas_height: f32,
        home_active: bool,
    ) -> Self {
        let columns = welcome_columns(width);
        let tile = tile_width(width, columns);
        let inner_width = (tile - 2.0 * TILE_PAD).max(1.0);
        let titles: f32 = WelcomeTile::ALL
            .iter()
            .map(|entry| {
                let wrapped = painter.layout_job(tile_title_job(
                    entry.title(),
                    &egui::FontId::proportional(TITLE_FONT),
                    theme::FG(),
                    inner_width,
                    Weight::Bold,
                ));
                wrapped.size().y
            })
            .fold(0.0, f32::max);
        let sentences: f32 = WelcomeTile::ALL
            .iter()
            .map(|entry| {
                let galley = painter.layout(
                    entry.sentence().to_owned(),
                    egui::FontId::proportional(SENTENCE_FONT),
                    theme::FG_SOFT(),
                    inner_width,
                );
                galley.size().y
            })
            .fold(0.0, f32::max);
        let title_band = titles.max(TITLE_FONT * TITLE_LINE_HEIGHT);
        let sentence_band = sentences.max(SENTENCE_FONT * SENTENCE_LINE_HEIGHT);
        let rows = u16::try_from(WelcomeTile::ALL.len().div_ceil(columns.max(1))).map_or(1.0, f32::from);
        let tile_height = TILE_PAD
            + art::ART_HEIGHT
            + TILE_INNER_GAP
            + title_band
            + TILE_INNER_GAP
            + sentence_band
            + TILE_INNER_GAP
            + ACTION_FONT * ACTION_LINE_HEIGHT
            + TILE_PAD;
        let heading_height = HEADING_FONT * HEADING_LINE_HEIGHT;
        let lead = painter.layout(
            super::LEAD.to_owned(),
            egui::FontId::proportional(LEAD_FONT),
            theme::FG_SOFT(),
            HEADING_MAX_WIDTH.min(width.max(1.0)),
        );
        let lead_height = lead.size().y;
        let extra_foot_rows = u16::try_from(foot_rows.saturating_sub(1)).map_or(0.0, f32::from);
        let shortcuts_height = SHORTCUTS_FONT * 1.45 + extra_foot_rows * SHORTCUT_ROW;
        let home_card_height = home_card::measure_height(painter, width, home_active);
        let pickup_height = if pickup_rows == 0 {
            0.0
        } else {
            pickup::SECTION_GAP + pickup::section_height(pickup_rows)
        };
        let block_height = HEADING_GAP
            + heading_height
            + HEADING_GAP
            + lead_height
            + HEADING_BLOCK_GAP
            + rows * tile_height
            + (rows - 1.0).max(0.0) * ROW_GAP
            + ROW_GAP
            + home_card_height
            + pickup_height
            + SHORTCUTS_GAP
            + shortcuts_height;
        let page = Self {
            columns,
            tile_width: tile,
            tile_height,
            title_band,
            sentence_band,
            heading_height,
            lead_height,
            home_card_height,
            pickup_height,
            art_height: art::ART_HEIGHT,
            block_height,
        };
        let art_height = page.art_height_that_fits(canvas_height);
        page.with_art_height(art_height)
    }

    fn rows(&self) -> f32 {
        u16::try_from(WelcomeTile::ALL.len().div_ceil(self.columns.max(1))).map_or(1.0, f32::from)
    }

    fn art_height_that_fits(&self, canvas_height: f32) -> f32 {
        let rows = self.rows();
        [art::ART_HEIGHT, art::ART_COMPACT_HEIGHT, 0.0]
            .into_iter()
            .find(|height| {
                let saved = rows * (art::ART_HEIGHT - height);
                fits(canvas_height, self.block_height - saved)
            })
            .unwrap_or(0.0)
    }

    fn with_art_height(self, art_height: f32) -> Self {
        let shorter = (art::ART_HEIGHT - art_height).max(0.0);
        Self {
            art_height,
            tile_height: self.tile_height - shorter,
            block_height: self.block_height - self.rows() * shorter,
            ..self
        }
    }

    pub(in crate::app) fn cell(&self, index: usize) -> (usize, usize) {
        let columns = self.columns.max(1);
        (index / columns, index % columns)
    }
}
