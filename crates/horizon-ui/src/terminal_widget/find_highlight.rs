use egui::{CornerRadius, Rect, Stroke, StrokeKind};
use horizon_core::search::{MAX_MATCHES, VisibleSearchHighlight};
use horizon_core::{PanelId, PanelSearchResult, SearchResults};

use crate::theme;

use super::grid_viewport::GridViewport;

/// Active single-panel find state owned by `SearchOverlay`.
///
/// Matches stay in the overlay's cached `SearchResults`; this struct stores
/// only the target panel, active match index, and the vertical scroll position
/// to restore on `Esc`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TerminalFindState {
    panel_id: PanelId,
    current_match: usize,
    saved_scroll: Option<usize>,
}

impl TerminalFindState {
    #[must_use]
    pub(crate) const fn new(panel_id: PanelId, current_match: usize) -> Self {
        Self {
            panel_id,
            current_match,
            saved_scroll: None,
        }
    }

    #[must_use]
    pub(crate) const fn panel_id(&self) -> PanelId {
        self.panel_id
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn current_match(&self) -> usize {
        self.current_match
    }

    #[must_use]
    pub(crate) const fn saved_scroll(&self) -> Option<usize> {
        self.saved_scroll
    }

    pub(crate) fn set_saved_scroll_if_unset(&mut self, rows_from_bottom: usize) {
        if self.saved_scroll.is_none() {
            self.saved_scroll = Some(rows_from_bottom);
        }
    }

    /// Advance to the next match with wrap-around. Returns `None` when no
    /// matches remain.
    pub(crate) fn step_next(&mut self, match_count: usize) -> Option<usize> {
        if match_count == 0 {
            return None;
        }
        self.current_match = (self.current_match + 1) % match_count;
        Some(self.current_match)
    }

    /// Move to the previous match with wrap-around. Returns `None` when no
    /// matches remain.
    pub(crate) fn step_prev(&mut self, match_count: usize) -> Option<usize> {
        if match_count == 0 {
            return None;
        }
        self.current_match = if self.current_match == 0 || self.current_match >= match_count {
            match_count - 1
        } else {
            self.current_match - 1
        };
        Some(self.current_match)
    }

    /// Clamp `current_match` after a live refresh. Returns `false` when the
    /// panel has no matches left and find mode must end.
    pub(crate) fn clamp_to_matches(&mut self, match_count: usize) -> bool {
        if match_count == 0 {
            return false;
        }
        if self.current_match >= match_count {
            self.current_match = match_count - 1;
        }
        true
    }

    #[must_use]
    pub(crate) fn highlights_in<'a>(
        &self,
        results: &'a SearchResults,
        panel_id: PanelId,
    ) -> Option<TerminalFindHighlights<'a>> {
        if self.panel_id != panel_id {
            return None;
        }
        Some(TerminalFindHighlights {
            result: panel_result_for(results, panel_id)?,
            current_match: self.current_match,
        })
    }

    #[must_use]
    pub(crate) fn count_label(&self, results: &SearchResults) -> Option<String> {
        let panel_result = panel_result_for(results, self.panel_id)?;
        (!panel_result.matches.is_empty()).then(|| format_match_count(self.current_match, panel_result.matches.len()))
    }

    /// Step to the next or previous match in `results` and return the row to
    /// scroll to.
    pub(crate) fn step_in(&mut self, results: &SearchResults, direction: FindStep) -> Option<FindTarget> {
        let panel_result = panel_result_for(results, self.panel_id)?;
        let next_idx = match direction {
            FindStep::Next => self.step_next(panel_result.matches.len())?,
            FindStep::Previous => self.step_prev(panel_result.matches.len())?,
        };
        let matched = panel_result.matches.get(next_idx)?;
        Some(FindTarget {
            panel_id: panel_result.panel_id,
            line_index: matched.line_index,
            total_lines: panel_result.total_lines,
        })
    }

    /// Reconcile against refreshed `results`; returns `false` when find mode
    /// should end.
    pub(crate) fn reconcile(&mut self, results: &SearchResults) -> bool {
        panel_result_for(results, self.panel_id)
            .is_some_and(|panel_result| self.clamp_to_matches(panel_result.matches.len()))
    }
}

/// Direction of one step between matches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FindStep {
    Next,
    Previous,
}

/// The match row that a panel scrolls to: `line_index` within the
/// `total_lines` of the search snapshot, oldest line first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FindTarget {
    pub(crate) panel_id: PanelId,
    pub(crate) line_index: usize,
    pub(crate) total_lines: usize,
}

fn panel_result_for(results: &SearchResults, panel_id: PanelId) -> Option<&PanelSearchResult> {
    results.panels.iter().find(|panel| panel.panel_id == panel_id)
}

/// Borrowed search snapshot passed to [`super::TerminalView`] for the single
/// panel currently in find mode.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TerminalFindHighlights<'a> {
    pub(crate) result: &'a PanelSearchResult,
    pub(crate) current_match: usize,
}

/// Format the right-aligned find count shown inside the toolbar search field.
#[must_use]
pub(crate) fn format_match_count(current_index: usize, total_matches: usize) -> String {
    let display_index = current_index.saturating_add(1).min(total_matches);
    if total_matches >= MAX_MATCHES {
        format!("{display_index} of {MAX_MATCHES}+")
    } else {
        format!("{display_index} of {total_matches}")
    }
}

/// Paint translucent highlight rectangles for visible matches in a separate pass
/// after `render_grid`, without mutating or invalidating `TerminalGridCache`.
pub(super) fn paint_find_highlights(
    ui: &egui::Ui,
    rect: Rect,
    highlights: &[VisibleSearchHighlight],
    viewport: &GridViewport,
) {
    if highlights.is_empty() {
        return;
    }

    let painter = ui.painter_at(rect);
    let match_fill = theme::alpha(theme::PALETTE_YELLOW(), 52);
    let current_fill = theme::alpha(theme::PALETTE_YELLOW(), 110);
    let current_stroke = Stroke::new(1.0, theme::alpha(theme::PALETTE_YELLOW(), 210));
    let radius = CornerRadius::same(2);

    for highlight in highlights {
        let Some(span_rect) =
            viewport.cell_span_rect(rect, highlight.viewport_row, highlight.start_col, highlight.width_cols)
        else {
            continue;
        };
        if highlight.is_current {
            painter.rect_filled(span_rect, radius, current_fill);
            painter.rect_stroke(span_rect, radius, current_stroke, StrokeKind::Inside);
        } else {
            painter.rect_filled(span_rect, radius, match_fill);
        }
    }
}

#[cfg(test)]
mod tests {
    use egui::{Context, Pos2, RawInput, Rect, Vec2};
    use horizon_core::search::{MAX_MATCHES, VisibleSearchHighlight};
    use horizon_core::{PanelId, TerminalGridSize};

    use super::{TerminalFindState, format_match_count, paint_find_highlights};
    use crate::terminal_widget::grid_viewport::{
        CellMetrics, GridFit, GridOffsets, GridViewport, GridViewportInput, grid_viewport,
    };
    use crate::test_egui::DiscardTextures;

    fn viewport_with_col0(col0: u16) -> GridViewport {
        grid_viewport(
            &GridViewportInput {
                body: Vec2::new(80.0, 64.0),
                base: CellMetrics {
                    font_size: 13.0,
                    char_width: 8.0,
                    line_height: 16.0,
                },
                grid: TerminalGridSize::new(4, 20),
                fit: GridFit::FitWidthThenScroll { floor: 1.0 },
                offsets: GridOffsets { row0: 0, col0 },
            },
            |_| Vec2::new(8.0, 16.0),
        )
    }

    #[test]
    fn step_next_and_prev_wrap_around() {
        let mut state = TerminalFindState::new(PanelId(1), 0);

        assert_eq!(state.step_prev(3), Some(2));
        assert_eq!(state.step_next(3), Some(0));
        assert_eq!(state.step_next(3), Some(1));
        assert_eq!(state.step_next(0), None);
        assert_eq!(state.step_prev(0), None);
    }

    #[test]
    fn clamp_to_matches_clamps_or_ends_when_empty() {
        let mut state = TerminalFindState::new(PanelId(1), 4);

        assert!(state.clamp_to_matches(2));
        assert_eq!(state.current_match(), 1);
        assert!(!state.clamp_to_matches(0));
    }

    #[test]
    fn format_match_count_handles_regular_and_capped_counts() {
        assert_eq!(format_match_count(2, 12), "3 of 12");
        assert_eq!(format_match_count(0, MAX_MATCHES), "1 of 200+");
        assert_eq!(format_match_count(2, MAX_MATCHES), "3 of 200+");
    }

    #[test]
    fn paint_find_highlights_respects_horizontal_scroll() {
        let ctx = Context::default();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(80.0, 64.0));
        let viewport = viewport_with_col0(5);
        let highlights = [
            // Completely left of col0=5: skipped.
            VisibleSearchHighlight {
                viewport_row: 0,
                start_col: 0,
                width_cols: 3,
                is_current: false,
            },
            // Visible at col 6..9 (relative col 1..4): painted with fill + stroke.
            VisibleSearchHighlight {
                viewport_row: 1,
                start_col: 6,
                width_cols: 3,
                is_current: true,
            },
        ];

        let output = ctx
            .run_ui(RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    paint_find_highlights(ui, rect, &highlights, &viewport);
                });
            })
            .discard_textures();

        let rect_shapes: Vec<Rect> = output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(shape) if shape.rect.size() == Vec2::new(24.0, 16.0) => Some(shape.rect),
                _ => None,
            })
            .collect();
        // Current match paints one filled rect and one stroked rect at col 6 - col0(5) = 1.
        assert_eq!(rect_shapes.len(), 2);
        assert_eq!(rect_shapes[0].min, Pos2::new(8.0, 16.0));
    }
}
