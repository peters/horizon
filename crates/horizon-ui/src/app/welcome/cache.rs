//! What the first start page remembers between frames: where its parts stand.
//!
//! The page of four tiles is measured once per width, canvas height, theme,
//! pickup row count, and shortcut row count. Wrapped text layout runs only when
//! one of those inputs changes.

use egui::Painter;

use super::art;
use super::home_card;
use super::layout::{ROW_GAP, tile_width, welcome_columns_for};
use super::pickup;
use super::{
    ACTION_FONT, ACTION_LINE_HEIGHT, HEADING_BLOCK_GAP, HEADING_FONT, HEADING_GAP, HEADING_LINE_HEIGHT,
    HEADING_MAX_WIDTH, LEAD_FONT, PAGE_PAD_TOP, SENTENCE_FONT, SENTENCE_LINE_HEIGHT, SHORTCUT_ROW, SHORTCUTS_FONT,
    SHORTCUTS_GAP, TILE_INNER_GAP, TILE_PAD, TITLE_FONT, TITLE_LINE_HEIGHT, WelcomeTarget, centred_job, tile_title_job,
};
use crate::theme;
use crate::typeface::Weight;

/// What the page remembers, so a still page lays nothing out again.
#[derive(Default)]
pub(in crate::app) struct WelcomeCache {
    key: Option<WelcomeKey>,
    metrics: Option<WelcomeMetrics>,
    heading: String,
    lead: String,
    #[cfg(test)]
    layouts: usize,
}

impl WelcomeCache {
    /// The cached heading, lead sentence, and layout metrics for `width`,
    /// `pickup_rows` rows of the pickup section, `foot_rows` rows of shortcuts,
    /// a canvas `canvas_height` tall, local home state, and `target`.
    #[expect(
        clippy::too_many_arguments,
        reason = "cache key inputs are passed directly without an extra wrapper allocation"
    )]
    pub(in crate::app) fn metrics(
        &mut self,
        painter: &Painter,
        width: f32,
        pickup_rows: usize,
        foot_rows: usize,
        canvas_height: f32,
        home_active: bool,
        target: WelcomeTarget<'_>,
    ) -> (&str, &str, WelcomeMetrics) {
        let resolved_theme = theme::current_theme();
        let width_bits = width.to_bits();
        let canvas_bits = canvas_height.to_bits();
        let matches = self.key.as_ref().is_some_and(|key| {
            key.matches(
                width_bits,
                canvas_bits,
                resolved_theme,
                pickup_rows,
                foot_rows,
                home_active,
                target,
            )
        });
        if !matches {
            self.key = Some(WelcomeKey::from_inputs(
                width_bits,
                canvas_bits,
                resolved_theme,
                pickup_rows,
                foot_rows,
                home_active,
                target,
            ));
            self.metrics = None;
            write_target_copy(target, &mut self.heading, &mut self.lead);
        }
        if let Some(metrics) = self.metrics {
            return (&self.heading, &self.lead, metrics);
        }
        #[cfg(test)]
        {
            self.layouts += 1;
        }
        let metrics = WelcomeMetrics::measure(
            painter,
            width,
            pickup_rows,
            foot_rows,
            canvas_height,
            home_active,
            target,
            &self.heading,
            &self.lead,
        );
        self.metrics = Some(metrics);
        (&self.heading, &self.lead, metrics)
    }

    #[cfg(test)]
    pub(in crate::app) fn layouts(&self) -> usize {
        self.layouts
    }
}

fn write_target_copy(target: WelcomeTarget<'_>, heading: &mut String, lead: &mut String) {
    heading.clear();
    lead.clear();
    match target {
        WelcomeTarget::Local => {
            heading.push_str(super::HEADING);
            lead.push_str(super::LEAD);
        }
        WelcomeTarget::Home {
            name,
            full_access: true,
            ..
        } => {
            use std::fmt::Write;
            let _ = write!(heading, "What do you want to do on {name}?");
            let _ = write!(
                lead,
                "{name} has no workspace yet. Choose a start below. It runs on {name}, not on this computer."
            );
        }
        WelcomeTarget::Home {
            name,
            full_access: false,
            ..
        } => {
            use std::fmt::Write;
            let _ = write!(heading, "What do you want to do on {name}?");
            let _ = write!(
                lead,
                "{name} has no workspace yet. This device can view and approve only."
            );
        }
    }
}

fn fits(canvas_height: f32, block_height: f32) -> bool {
    canvas_height >= block_height + 2.0 * f32::from(PAGE_PAD_TOP)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum WelcomeKeyTarget {
    Local { home_active: bool },
    Home { name: String, full_access: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct WelcomeKey {
    width: u32,
    canvas: u32,
    theme: theme::ResolvedTheme,
    pickup_rows: usize,
    foot_rows: usize,
    target: WelcomeKeyTarget,
}

impl WelcomeKey {
    #[expect(clippy::too_many_arguments, reason = "compares cache inputs without allocating")]
    fn matches(
        &self,
        width: u32,
        canvas: u32,
        theme: theme::ResolvedTheme,
        pickup_rows: usize,
        foot_rows: usize,
        home_active: bool,
        target: WelcomeTarget<'_>,
    ) -> bool {
        if self.width != width
            || self.canvas != canvas
            || self.theme != theme
            || self.pickup_rows != pickup_rows
            || self.foot_rows != foot_rows
        {
            return false;
        }
        match (&self.target, target) {
            (WelcomeKeyTarget::Local { home_active: cached }, WelcomeTarget::Local) => *cached == home_active,
            (
                WelcomeKeyTarget::Home {
                    name: cached_name,
                    full_access: cached_access,
                },
                WelcomeTarget::Home { name, full_access, .. },
            ) => cached_name == name && *cached_access == full_access,
            _ => false,
        }
    }

    fn from_inputs(
        width: u32,
        canvas: u32,
        theme: theme::ResolvedTheme,
        pickup_rows: usize,
        foot_rows: usize,
        home_active: bool,
        target: WelcomeTarget<'_>,
    ) -> Self {
        let target_key = match target {
            WelcomeTarget::Local => WelcomeKeyTarget::Local { home_active },
            WelcomeTarget::Home { name, full_access, .. } => WelcomeKeyTarget::Home {
                name: name.to_owned(),
                full_access,
            },
        };
        Self {
            width,
            canvas,
            theme,
            pickup_rows,
            foot_rows,
            target: target_key,
        }
    }
}

/// Where every part of the page stands, for one width and one theme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::app) struct WelcomeMetrics {
    pub(in crate::app) tile_count: usize,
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

fn measure_tile_bands(painter: &Painter, tiles: &[super::WelcomeTile], inner_width: f32) -> (f32, f32) {
    if tiles.is_empty() {
        return (0.0, 0.0);
    }
    let max_title_height: f32 = tiles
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
    let max_sentence_height: f32 = tiles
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
    (
        max_title_height.max(TITLE_FONT * TITLE_LINE_HEIGHT),
        max_sentence_height.max(SENTENCE_FONT * SENTENCE_LINE_HEIGHT),
    )
}

impl WelcomeMetrics {
    #[expect(
        clippy::too_many_arguments,
        reason = "layout measurement takes explicit inputs to remain pure"
    )]
    fn measure(
        painter: &Painter,
        width: f32,
        pickup_rows: usize,
        foot_rows: usize,
        canvas_height: f32,
        home_active: bool,
        target: WelcomeTarget<'_>,
        heading: &str,
        lead_text: &str,
    ) -> Self {
        let tiles = target.tiles();
        let tile_count = tiles.len();
        let columns = welcome_columns_for(width, tile_count);
        let tile = if columns == 0 { 0.0 } else { tile_width(width, columns) };
        let inner_width = (tile - 2.0 * TILE_PAD).max(1.0);
        let (title_band, sentence_band) = measure_tile_bands(painter, tiles, inner_width);
        let rows = if tile_count == 0 {
            0.0
        } else {
            u16::try_from(tile_count.div_ceil(columns.max(1))).map_or(1.0, f32::from)
        };
        let tile_height = if tile_count == 0 {
            0.0
        } else {
            TILE_PAD
                + art::ART_HEIGHT
                + TILE_INNER_GAP
                + title_band
                + TILE_INNER_GAP
                + sentence_band
                + TILE_INNER_GAP
                + ACTION_FONT * ACTION_LINE_HEIGHT
                + TILE_PAD
        };
        let heading_height = if target.is_local() {
            HEADING_FONT * HEADING_LINE_HEIGHT
        } else {
            let wrapped = painter.layout_job(centred_job(
                heading,
                &egui::FontId::proportional(HEADING_FONT),
                theme::FG(),
                width.max(1.0),
                Weight::Black,
            ));
            wrapped.size().y.max(HEADING_FONT * HEADING_LINE_HEIGHT)
        };
        let lead = painter.layout(
            lead_text.to_owned(),
            egui::FontId::proportional(LEAD_FONT),
            theme::FG_SOFT(),
            HEADING_MAX_WIDTH.min(width.max(1.0)),
        );
        let lead_height = lead.size().y;
        let extra_foot_rows = u16::try_from(foot_rows.saturating_sub(1)).map_or(0.0, f32::from);
        let shortcuts_height = SHORTCUTS_FONT * 1.45 + extra_foot_rows * SHORTCUT_ROW;
        let home_card_height = if target.is_local() {
            home_card::measure_height(painter, width, home_active)
        } else {
            0.0
        };
        let home_section_height = if target.is_local() {
            ROW_GAP + home_card_height
        } else {
            0.0
        };
        let pickup_height = if !target.is_local() || pickup_rows == 0 {
            0.0
        } else {
            pickup::SECTION_GAP + pickup::section_height(pickup_rows)
        };
        let tiles_section_height = if tile_count == 0 {
            0.0
        } else {
            HEADING_BLOCK_GAP + rows * tile_height + (rows - 1.0).max(0.0) * ROW_GAP
        };
        let block_height = HEADING_GAP
            + heading_height
            + HEADING_GAP
            + lead_height
            + tiles_section_height
            + home_section_height
            + pickup_height
            + SHORTCUTS_GAP
            + shortcuts_height;
        let initial_art_height = if tile_count == 0 { 0.0 } else { art::ART_HEIGHT };
        let page = Self {
            tile_count,
            columns,
            tile_width: tile,
            tile_height,
            title_band,
            sentence_band,
            heading_height,
            lead_height,
            home_card_height,
            pickup_height,
            art_height: initial_art_height,
            block_height,
        };
        if tile_count == 0 {
            return page;
        }
        let art_height = page.art_height_that_fits(canvas_height);
        page.with_art_height(art_height)
    }

    fn rows(&self) -> f32 {
        if self.tile_count == 0 {
            0.0
        } else {
            u16::try_from(self.tile_count.div_ceil(self.columns.max(1))).map_or(1.0, f32::from)
        }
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
