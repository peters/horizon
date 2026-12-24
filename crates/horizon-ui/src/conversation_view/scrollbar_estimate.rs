//! Scrollbar top-reserve estimation and UI paging state for paged conversation
//! history.
//!
//! [`HistoryScrollbarEstimate`] estimates the vertical height of unloaded older
//! scrollback rows above the oldest loaded block so the scrollbar thumb tracks
//! the full transcript without jumping as pages arrive. It keys exclusively on
//! [`LayoutInputs`] (via [`LayoutInputs::same_layout_context`]) and never stores
//! independent width or zoom fields.

use horizon_conversation::BlockId;
use horizon_core::{HistoryViewKey, ReadingPosition, ReadingTarget};

use super::cache::LayoutInputs;
pub(crate) use super::virtual_list::SeenPlace;

/// Maximum virtual height (logical points) reserved above loaded blocks for
/// unloaded older scrollback.
///
/// Covers 24,000 scrollback rows at 4x zoom (~1.44M pt) without clipping while
/// keeping `f32` precision at <= 0.25 pt (< 0.5 px) and letting `f64` prefix
/// sums stay drift-free.
pub const MAX_UNLOADED_SPACER_HEIGHT: f32 = 4_000_000.0;

/// Exponential smoothing weight applied to `px_per_row` when a newly loaded or
/// released page changes the unloaded row count.
///
/// Validated against recorded transcripts and 6k/24k bimodal density shifts so
/// single-page arrivals keep scrollbar thumb movement bounded.
pub const CALIBRATION_SMOOTHING_ALPHA: f64 = 0.08;

/// Default row-height multiplier relative to `body_line_height` before the
/// first loaded document supplies enough rows to calibrate directly.
const DEFAULT_ROW_HEIGHT_FACTOR: f32 = 0.65;

/// Lower clamp on calibrated `px_per_row` relative to `body_line_height`.
const MIN_PX_PER_ROW_FACTOR: f32 = 0.25;

/// Upper clamp on calibrated `px_per_row` relative to `body_line_height`.
const MAX_PX_PER_ROW_FACTOR: f32 = 4.0;

/// Minimum top reserve (in multiples of `body_line_height`) whenever unloaded
/// older rows remain, ensuring the static loading row fits without clipping.
const MIN_LOADING_RESERVE_FACTOR: f32 = 1.5;

/// Minimum loaded rows required before observing `loaded_height / loaded_rows`.
const MIN_CALIBRATION_ROWS: usize = 16;

/// Paged-history extent metadata passed into [`super::ConversationView::show`]
/// for one frame.
///
/// Built in one place from the panel's conversation source (or left at
/// [`Self::default`] for unpaged and remote-sync views) so layout, anchor
/// capture, loading-row painting, and prefetch checks observe one value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HistoryExtentInput {
    /// Monotonic generation identifying the coordinate space of the document.
    pub history_generation: u64,
    /// Physical rows covered by the loaded document, in the same units as
    /// `unloaded_older_rows`.
    pub loaded_rows: usize,
    /// Physical scrollback rows remaining unloaded above the oldest loaded block.
    pub unloaded_older_rows: usize,
    /// Whether older history remains above the oldest loaded block.
    pub has_more_above: bool,
    /// Whether an older-page load job is currently in flight on the worker.
    pub loading_older: bool,
}

impl HistoryExtentInput {
    /// Unloaded rows represented by the top reserve (`0` when no older history
    /// can be loaded above the oldest loaded block and no request is pending).
    #[must_use]
    pub const fn effective_unloaded_rows(self) -> usize {
        if self.has_more_above || self.loading_older {
            if self.unloaded_older_rows > 0 {
                self.unloaded_older_rows
            } else {
                1
            }
        } else {
            0
        }
    }
}

/// Target of the last single-shot prefetch attempt so steady frames at the same
/// `(tail_revision, history_generation)` never loop on `NoMoreHistory` or
/// `NotLoaded`.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrefetchTarget {
    /// Prefetching the next page above `oldest_loaded_line`.
    OlderAbove(Option<u64>),
    /// Reloading a released middle gap immediately before `right_range_start_line`.
    GapBefore(u64),
}

/// Bounded restore state armed after a coordinate-preserving PTY width reflow.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReflowRestoreState {
    /// Saved logical line of the top-visible block before the width reflow.
    pub(crate) target_line: u64,
    /// Number of bounded `request_page_containing` worker steps scheduled.
    pub(crate) steps_taken: usize,
    /// Consecutive `NotLoaded` responses observed while waiting for live sync.
    pub(crate) sync_retries: u8,
}

/// Reading position of a mirrored panel, recorded while the view is off the live bottom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RemoteReading {
    /// Live revision, history generation and top-visible block of the capture.
    pub(crate) key: (HistoryViewKey, BlockId),
    /// Message at the top of the view, by content.
    pub(crate) position: ReadingPosition,
    /// Exact place of that message on the screen.
    pub(crate) place: SeenPlace,
    /// Latest full document at capture, only for a message in an older page.
    pub(crate) older_page_full: Option<u64>,
}

/// Restore state armed when a new stream epoch replaces the document of a mirrored panel, or
/// when the mirrored document shows again after an interruption, while the view is off the
/// live bottom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RemoteRestoreState {
    /// Message that was at the top of the view in the old epoch.
    pub(crate) position: ReadingPosition,
    /// Exact place of that message on the screen.
    pub(crate) place: SeenPlace,
    /// Last search inputs. Paging can end without changing the displayed blocks.
    pub(crate) searched: Option<(usize, u64, usize, bool)>,
    /// Block of the message in the document that the restore searched last.
    pub(crate) found: Option<BlockId>,
    /// Contiguous lines that the restore searched without a match up to the live end.
    /// A match in the live tail clears this range until the next search. A match with a saved
    /// neighbour outside the loaded part is not in this range.
    pub(crate) searched_lines: Option<(u64, u64)>,
    /// Time when the new epoch started. The restore stops after a fixed time from here.
    pub(crate) started: std::time::Instant,
    /// `true` when a new stream epoch started the restore. Its live tail can still grow,
    /// so the restore holds a message that is in the live tail.
    pub(crate) new_epoch: bool,
}

/// Per-panel UI paging controller state owned by [`super::ConversationView`].
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct ConversationPagingState {
    /// Latest `history_generation` observed from the local conversation source.
    pub(crate) last_seen_generation: u64,
    /// Block and fraction at the top of the local view, retained while older pages reload.
    pub(crate) last_reading_anchor: Option<ReadingTarget>,
    /// Active bounded restore state after a coordinate-preserving width reflow.
    pub(crate) reflow_restore: Option<ReflowRestoreState>,
    /// Last `(tail_revision, history_generation, target)` where prefetch ran.
    pub(crate) last_prefetch_attempt: Option<(u64, u64, PrefetchTarget)>,
    /// Newest stream epoch shown for a mirrored panel, `0` before the first one.
    pub(crate) remote_stream_epoch: u64,
    /// Reading position of a mirrored panel while the view is off the live bottom and the
    /// home is connected.
    pub(crate) remote_reading: Option<RemoteReading>,
    /// Active restore of the reading position after a new stream epoch of a mirrored panel.
    pub(crate) remote_restore: Option<RemoteRestoreState>,
    /// `true` after a frame of a mirrored panel without the mirrored document of a live
    /// connection, until the next frame with it.
    pub(crate) remote_interrupted: bool,
    /// Frame number of the last frame that showed the mirrored document.
    pub(crate) remote_last_frame: u64,
}

/// Smoothed height estimate for unloaded older scrollback rows.
///
/// Keyed solely by [`LayoutInputs`] so zoom, reading-column width, font size,
/// line height, DPI, or theme changes automatically recalibrate the estimate.
#[derive(Clone, Copy, Debug, Default)]
pub struct HistoryScrollbarEstimate {
    layout_inputs: Option<LayoutInputs>,
    px_per_row: f32,
    calibrated: bool,
    last_loaded_rows: usize,
    last_unloaded_rows: usize,
    top_reserve_height: f32,
}

impl HistoryScrollbarEstimate {
    /// Whether the cached estimate matches `layout_inputs` under
    /// [`LayoutInputs::same_layout_context`].
    #[must_use]
    pub fn matches_layout(&self, layout_inputs: LayoutInputs) -> bool {
        self.layout_inputs
            .is_some_and(|prev| prev.same_layout_context(&layout_inputs))
    }

    /// Current top-reserve height in logical points (`0.0` when no unloaded
    /// older rows remain).
    #[must_use]
    pub const fn top_reserve_height(&self) -> f32 {
        self.top_reserve_height
    }

    /// Current calibrated height per physical row in logical points.
    #[cfg(test)]
    #[must_use]
    pub const fn px_per_row(&self) -> f32 {
        self.px_per_row
    }

    /// Update calibration and recompute [`Self::top_reserve_height`] for the
    /// supplied layout context and loaded/unloaded row counts.
    pub fn update(
        &mut self,
        layout_inputs: LayoutInputs,
        loaded_height: f32,
        loaded_rows: usize,
        unloaded_older_rows: usize,
    ) -> f32 {
        let base_line_height = layout_line_height(layout_inputs);
        if !self.matches_layout(layout_inputs) {
            self.layout_inputs = Some(layout_inputs);
            self.calibrated = false;
            self.px_per_row = base_line_height * DEFAULT_ROW_HEIGHT_FACTOR;
        }

        let min_px = (base_line_height * MIN_PX_PER_ROW_FACTOR).max(1.0);
        let max_px = (base_line_height * MAX_PX_PER_ROW_FACTOR).max(min_px);
        let unloaded_changed = unloaded_older_rows != self.last_unloaded_rows;

        if loaded_rows >= MIN_CALIBRATION_ROWS && loaded_height > 0.0 && loaded_height.is_finite() {
            let loaded_rows_f64 = usize_to_f64(loaded_rows);
            #[allow(clippy::cast_possible_truncation)]
            let observed = ((f64::from(loaded_height) / loaded_rows_f64) as f32).clamp(min_px, max_px);
            if !self.calibrated {
                self.px_per_row = observed;
                self.calibrated = true;
            } else if unloaded_changed {
                let blended = f64::from(self.px_per_row) * (1.0 - CALIBRATION_SMOOTHING_ALPHA)
                    + f64::from(observed) * CALIBRATION_SMOOTHING_ALPHA;
                #[allow(clippy::cast_possible_truncation)]
                {
                    self.px_per_row = (blended as f32).clamp(min_px, max_px);
                }
            }
        }

        self.last_loaded_rows = loaded_rows;
        self.last_unloaded_rows = unloaded_older_rows;
        self.top_reserve_height = if unloaded_older_rows == 0 {
            0.0
        } else {
            let raw = usize_to_f64(unloaded_older_rows) * f64::from(self.px_per_row);
            let min_reserve = f64::from(base_line_height * MIN_LOADING_RESERVE_FACTOR);
            #[allow(clippy::cast_possible_truncation)]
            {
                raw.clamp(min_reserve, f64::from(MAX_UNLOADED_SPACER_HEIGHT)) as f32
            }
        };
        self.top_reserve_height
    }
}

#[must_use]
fn layout_line_height(inputs: LayoutInputs) -> f32 {
    let lh = f32::from_bits(inputs.line_height_bits);
    if lh.is_finite() && lh > 0.0 { lh } else { 22.4 }
}

#[must_use]
fn usize_to_f64(value: usize) -> f64 {
    f64::from(u32::try_from(value).unwrap_or(u32::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation_view::cache::{LayoutKeyParams, TAG_BLOCK_LAYOUT};
    use crate::theme::ResolvedTheme;

    fn sample_inputs(width: f32, zoom: f32, line_height: f32, font_size: f32) -> LayoutInputs {
        let font = egui::FontId::proportional(font_size);
        LayoutInputs::from_params(LayoutKeyParams {
            tag: TAG_BLOCK_LAYOUT,
            content_hash: 0,
            wrap_width: width,
            font: &font,
            line_height,
            text_color: egui::Color32::WHITE,
            bg_color: egui::Color32::BLACK,
            theme: ResolvedTheme::Dark,
            zoom,
            pixels_per_point: 1.0,
            indent: 0.0,
            marker_width: 0.0,
            style_flags: 0,
        })
    }

    #[test]
    fn recalibrates_when_any_layout_context_field_changes() {
        let mut est = HistoryScrollbarEstimate::default();
        let base = sample_inputs(720.0, 1.0, 22.4, 14.0);
        let r1 = est.update(base, 4_000.0, 250, 1_000);
        assert!((est.px_per_row() - 16.0).abs() < 0.01);
        assert!((r1 - 16_000.0).abs() < 0.01);

        // Zoom change (2x) resets calibration immediately instead of dragging old 1x density.
        let zoomed = sample_inputs(1_440.0, 2.0, 44.8, 28.0);
        assert!(!est.matches_layout(zoomed));
        let r2 = est.update(zoomed, 8_000.0, 250, 1_000);
        assert!((est.px_per_row() - 32.0).abs() < 0.01);
        assert!((r2 - 32_000.0).abs() < 0.01);

        // Width change alone (tighter column wraps taller) also recalibrates immediately.
        let narrow = sample_inputs(360.0, 2.0, 44.8, 28.0);
        assert!(!est.matches_layout(narrow));
        let r3 = est.update(narrow, 12_000.0, 250, 1_000);
        assert!((est.px_per_row() - 48.0).abs() < 0.01);
        assert!((r3 - 48_000.0).abs() < 0.01);

        // Font-size change alone recalibrates immediately.
        let bigger_font = sample_inputs(360.0, 2.0, 44.8, 32.0);
        assert!(!est.matches_layout(bigger_font));
        let _ = est.update(bigger_font, 14_000.0, 250, 1_000);
        assert!((est.px_per_row() - 56.0).abs() < 0.01);
    }

    #[test]
    fn zero_unloaded_rows_always_clears_top_reserve() {
        let mut est = HistoryScrollbarEstimate::default();
        let inputs = sample_inputs(720.0, 1.0, 22.4, 14.0);
        assert!(est.update(inputs, 4_000.0, 250, 500) > 0.0);
        assert_eq!(est.update(inputs, 12_000.0, 750, 0), 0.0);
        assert_eq!(est.top_reserve_height(), 0.0);
    }

    #[test]
    fn handles_24k_rows_at_4x_zoom_without_clipping() {
        let mut est = HistoryScrollbarEstimate::default();
        let inputs_4x = sample_inputs(2_880.0, 4.0, 89.6, 56.0);
        // 60 pt/row at 4x zoom across 23,500 unloaded rows = 1,410,000 pt < MAX_UNLOADED_SPACER_HEIGHT.
        let reserve = est.update(inputs_4x, 30_000.0, 500, 23_500);
        assert!((reserve - 1_410_000.0).abs() < 1.0);
        assert!(reserve < MAX_UNLOADED_SPACER_HEIGHT);
    }

    fn rows_f32(rows: usize) -> f32 {
        f32::from(u16::try_from(rows).expect("test row count fits in u16"))
    }

    #[test]
    fn uniform_page_arrivals_keep_total_height_and_thumb_fraction_invariant() {
        let mut est = HistoryScrollbarEstimate::default();
        let inputs = sample_inputs(720.0, 1.0, 22.4, 14.0);
        let density = 15.0_f32;
        let total_rows = 24_000_usize;
        let viewport = 700.0_f32;

        let mut loaded_rows = 400_usize;
        let mut loaded_h = rows_f32(loaded_rows) * density;
        let mut reserve = est.update(inputs, loaded_h, loaded_rows, total_rows - loaded_rows);
        let mut prev_total = reserve + loaded_h;
        let mut max_thumb_jump = 0.0_f32;

        // Keep reading anchor at row 23,700 (300 rows from live end) while pages arrive above.
        let anchor_from_bottom = 300.0 * density;
        let mut prev_frac = ((prev_total - anchor_from_bottom) / (prev_total - viewport)).clamp(0.0, 1.0);

        while loaded_rows < total_rows {
            let add = 512.min(total_rows - loaded_rows);
            loaded_rows += add;
            loaded_h = rows_f32(loaded_rows) * density;
            reserve = est.update(inputs, loaded_h, loaded_rows, total_rows - loaded_rows);
            let total = reserve + loaded_h;
            let frac = ((total - anchor_from_bottom) / (total - viewport)).clamp(0.0, 1.0);
            max_thumb_jump = max_thumb_jump.max((frac - prev_frac).abs());
            prev_frac = frac;
            prev_total = total;
        }
        assert_eq!(reserve, 0.0);
        assert!(
            max_thumb_jump < 1e-4,
            "uniform 24k thumb jump {max_thumb_jump} exceeded 1e-4"
        );
        assert!((prev_total - rows_f32(total_rows) * density).abs() < 1.0);
    }

    #[test]
    fn bimodal_density_shift_keeps_single_page_thumb_jump_bounded() {
        let mut est = HistoryScrollbarEstimate::default();
        let inputs = sample_inputs(720.0, 1.0, 22.4, 14.0);
        let total_rows = 24_000_usize;
        let viewport = 700.0_f32;

        // Bottom half dense code (10 pt/row), top half airy prose (26 pt/row).
        let mut loaded_rows = 400_usize;
        let mut loaded_h = 400.0 * 10.0;
        let mut reserve = est.update(inputs, loaded_h, loaded_rows, total_rows - loaded_rows);
        let anchor_from_bottom = 200.0 * 10.0;
        let mut prev_frac =
            ((reserve + loaded_h - anchor_from_bottom) / (reserve + loaded_h - viewport)).clamp(0.0, 1.0);
        let mut max_thumb_jump = 0.0_f32;

        while loaded_rows < total_rows {
            let add = 512.min(total_rows - loaded_rows);
            let prev_loaded = loaded_rows;
            loaded_rows += add;
            let page_density = if prev_loaded < total_rows / 2 { 10.0 } else { 26.0 };
            loaded_h += rows_f32(add) * page_density;
            reserve = est.update(inputs, loaded_h, loaded_rows, total_rows - loaded_rows);
            let total = reserve + loaded_h;
            let frac = ((total - anchor_from_bottom) / (total - viewport)).clamp(0.0, 1.0);
            max_thumb_jump = max_thumb_jump.max((frac - prev_frac).abs());
            prev_frac = frac;
        }

        assert!(
            max_thumb_jump < 0.025,
            "24k bimodal single-page thumb jump {max_thumb_jump:.5} exceeded 0.025"
        );
    }
}
