use egui::{CornerRadius, Pos2, Rect, Vec2};
use horizon_core::Terminal;

use crate::theme;

use super::grid_viewport::GridViewport;
use super::layout::{SCROLLBAR_MIN_TRACK_HEIGHT, usize_to_f32};

pub(super) const HIGHLIGHT_SECONDS: f64 = 0.9;
const HIGHLIGHT_MAX_ALPHA: f64 = 72.0;
const TICK_HEIGHT: f32 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ScrollbarMarksKey {
    instance_id: u64,
    content_generation: u64,
    line_marks_generation: u64,
    track_height_px: u32,
    scrollback_limit: usize,
    screen_rows: u16,
}

#[derive(Clone, Debug, Default)]
pub(super) struct InputMarksState {
    highlight_started: Option<f64>,
    cache_key: Option<ScrollbarMarksKey>,
    ticks: Vec<f32>,
    scratch: Vec<usize>,
}

impl InputMarksState {
    pub(super) fn arm_highlight(&mut self, ctx: &egui::Context) {
        self.highlight_started = Some(ctx.input(|input| input.time));
        ctx.request_repaint();
    }

    pub(super) fn clear_highlight(&mut self) {
        self.highlight_started = None;
    }
}

pub(super) fn render_active_mark_highlight(
    ui: &egui::Ui,
    body: Rect,
    terminal: &Terminal,
    display_offset: usize,
    viewport: &GridViewport,
    state: &mut InputMarksState,
) {
    let Some(started) = state.highlight_started else {
        return;
    };
    let elapsed = ui.ctx().input(|input| input.time) - started;
    let Some(alpha) = highlight_alpha(elapsed) else {
        state.highlight_started = None;
        return;
    };
    ui.ctx().request_repaint();

    let Some((line_index, total_lines)) = terminal.active_line_mark() else {
        state.highlight_started = None;
        return;
    };
    let Some(grid_row) = mark_viewport_row(line_index, total_lines, terminal.rows(), display_offset) else {
        return;
    };
    let Some(cell) = viewport.cell_rect(body, grid_row, usize::from(viewport.first.col0)) else {
        return;
    };

    let band = Rect::from_min_max(Pos2::new(body.min.x, cell.min.y), Pos2::new(body.max.x, cell.max.y));
    ui.painter_at(body)
        .rect_filled(band, CornerRadius::ZERO, theme::alpha(theme::ACCENT(), alpha));
}

pub(super) fn render_scrollbar_marks(ui: &egui::Ui, track: Rect, terminal: &Terminal, state: &mut InputMarksState) {
    let track_height = track.height();
    if track_height < SCROLLBAR_MIN_TRACK_HEIGHT {
        return;
    }

    let scrollback_limit = terminal.scrollback_limit();
    let screen_rows = terminal.rows();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let track_height_px = track_height.round().max(0.0) as u32;
    let key = ScrollbarMarksKey {
        instance_id: terminal.instance_id(),
        content_generation: terminal.content_generation(),
        line_marks_generation: terminal.line_marks_generation(),
        track_height_px,
        scrollback_limit,
        screen_rows,
    };

    if state.cache_key != Some(key) {
        let total_lines = terminal.line_mark_rows(&mut state.scratch);
        compute_scrollbar_ticks(&state.scratch, total_lines, track_height, &mut state.ticks);
        state.cache_key = Some(key);
    }

    if state.ticks.is_empty() {
        return;
    }

    let painter = ui.painter_at(track.expand2(Vec2::new(2.0, 0.0)));
    let color = theme::alpha(theme::PALETTE_YELLOW(), 220);
    let x_min = track.min.x - 1.0;
    let width = track.width() + 1.0;
    for &y_offset in &state.ticks {
        let rect = Rect::from_min_size(Pos2::new(x_min, track.min.y + y_offset), Vec2::new(width, TICK_HEIGHT));
        painter.rect_filled(rect, CornerRadius::ZERO, color);
    }
}

#[must_use]
fn highlight_alpha(elapsed: f64) -> Option<u8> {
    if !elapsed.is_finite() || elapsed < 0.0 || elapsed >= HIGHLIGHT_SECONDS {
        return None;
    }
    let remaining = 1.0 - (elapsed / HIGHLIGHT_SECONDS);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let alpha = (remaining * HIGHLIGHT_MAX_ALPHA)
        .round()
        .clamp(0.0, HIGHLIGHT_MAX_ALPHA) as u8;
    (alpha > 0).then_some(alpha)
}

#[must_use]
fn mark_viewport_row(line_index: usize, total_lines: usize, screen_rows: u16, display_offset: usize) -> Option<usize> {
    let screen_rows = usize::from(screen_rows);
    let history = total_lines.saturating_sub(screen_rows);
    let top_line_index = history.saturating_sub(display_offset);
    let grid_row = line_index.checked_sub(top_line_index)?;
    (grid_row < screen_rows).then_some(grid_row)
}

/// Map each mark to the track with the range of the thumb: the stored lines, not the scrollback limit.
fn compute_scrollbar_ticks(mark_rows: &[usize], total_lines: usize, track_height: f32, out: &mut Vec<f32>) {
    out.clear();
    if mark_rows.is_empty() || total_lines == 0 || track_height < SCROLLBAR_MIN_TRACK_HEIGHT {
        return;
    }
    let total_span = usize_to_f32(total_lines);
    let max_y = (track_height - TICK_HEIGHT).max(0.0);

    for &line_index in mark_rows {
        if line_index >= total_lines {
            continue;
        }
        let center_y = track_height * (usize_to_f32(line_index) + 0.5) / total_span;
        let y_offset = (center_y - TICK_HEIGHT * 0.5).clamp(0.0, max_y).round();
        if out.last().is_none_or(|&prev| (prev - y_offset).abs() >= 1.0) {
            out.push(y_offset);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{HIGHLIGHT_SECONDS, TICK_HEIGHT, compute_scrollbar_ticks, highlight_alpha, mark_viewport_row};

    #[test]
    fn scrollbar_ticks_map_bottom_top_and_merge_same_pixel_row() {
        let mut ticks = Vec::new();
        // Bottom row and top of a full history (90 history + 10 screen = 100 span, 200 px track).
        compute_scrollbar_ticks(&[0, 99], 100, 200.0, &mut ticks);
        assert_eq!(ticks, vec![0.0, 200.0 - TICK_HEIGHT]);

        // Adjacent marks in a deep history that land on the same pixel row merge into one tick.
        compute_scrollbar_ticks(&[0, 1, 2], 10_010, 100.0, &mut ticks);
        assert_eq!(ticks.len(), 1);
        assert!((ticks[0] - 0.0).abs() <= f32::EPSILON);

        // Empty marks produce no ticks.
        compute_scrollbar_ticks(&[], 100, 200.0, &mut ticks);
        assert!(ticks.is_empty());
    }

    #[test]
    fn highlight_alpha_fades_out_and_stops_at_duration() {
        let start = highlight_alpha(0.0).expect("alpha at start");
        let mid = highlight_alpha(HIGHLIGHT_SECONDS * 0.5).expect("alpha at midpoint");
        let near_end = highlight_alpha(HIGHLIGHT_SECONDS * 0.9).expect("alpha near end");
        assert!(start > mid);
        assert!(mid > near_end);
        assert_eq!(highlight_alpha(HIGHLIGHT_SECONDS), None);
        assert_eq!(highlight_alpha(HIGHLIGHT_SECONDS + 0.5), None);
        assert_eq!(highlight_alpha(-0.1), None);
    }

    #[test]
    fn mark_viewport_row_accounts_for_display_offset() {
        // 100 history + 24 screen = 124 total lines.
        assert_eq!(mark_viewport_row(100, 124, 24, 0), Some(0));
        assert_eq!(mark_viewport_row(123, 124, 24, 0), Some(23));
        assert_eq!(mark_viewport_row(99, 124, 24, 0), None);
        assert_eq!(mark_viewport_row(90, 124, 24, 10), Some(0));
        assert_eq!(mark_viewport_row(113, 124, 24, 10), Some(23));
        assert_eq!(mark_viewport_row(114, 124, 24, 10), None);
    }
}
