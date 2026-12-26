use egui::{Context, Vec2};
use horizon_core::Terminal;

use super::grid_viewport::{GridOffsets, GridViewport};

const FOLLOW_BAND_MARGIN: i32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MeasuredCellCache {
    font_size_bits: u32,
    atlas_epoch: u64,
    cell_x_bits: u32,
    cell_y_bits: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct HorizontalFollowState {
    pub(super) col0: u16,
    pub(super) h_armed: bool,
    pub(super) armed_saw_output: bool,
    pub(super) last_generation: u64,
    pub(super) had_overflow: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FollowStepOutcome {
    pub(super) state: HorizontalFollowState,
    pub(super) request_repaint: bool,
}

/// Smallest viewport-offset change that keeps `cursor_cell` at least `M` cells
/// inside each edge of `[offset, offset + visible_cells - 1]`, where
/// `M = min(4, (visible_cells - 1) / 2)`.
///
/// Shared by horizontal column follow and vertical row follow.
#[must_use]
pub(super) fn band_move(offset: u16, visible_cells: u16, max_offset: u16, cursor_cell: u16) -> u16 {
    if max_offset == 0 {
        return 0;
    }
    let visible = i32::from(visible_cells.max(1));
    let margin = FOLLOW_BAND_MARGIN.min((visible - 1) / 2);
    let cursor = i32::from(cursor_cell);
    let lo = cursor - (visible - 1 - margin);
    let hi = cursor - margin;
    let moved = i32::from(offset).clamp(lo, hi).clamp(0, i32::from(max_offset));
    u16::try_from(moved).unwrap_or(0)
}

/// Decompose a combined vertical scroll position `v` (lines from the bottom of
/// the live grid, `0..=history + max_row0`) into `(display_offset, row0)`.
///
/// Scrolling up first walks from `row0 = max_row0` up to `row0 = 0` inside the
/// live grid (`display_offset = 0`), then enters scrollback (`row0 = 0`,
/// `display_offset = v - max_row0`).
#[must_use]
pub(super) fn combined_to_vertical(v: usize, history: usize, max_row0: u16) -> (usize, u16) {
    let limit = history.saturating_add(usize::from(max_row0));
    let clamped = v.min(limit);
    let max_r0 = usize::from(max_row0);
    let grid_up = clamped.min(max_r0);
    let row0 = max_row0.saturating_sub(u16::try_from(grid_up).unwrap_or(max_row0));
    let display_offset = clamped.saturating_sub(grid_up);
    (display_offset, row0)
}

/// Recompose `(display_offset, row0)` into the combined vertical scroll
/// position `v` (`0..=history + max_row0`).
#[must_use]
pub(super) fn vertical_to_combined(display_offset: usize, row0: u16, history: usize, max_row0: u16) -> usize {
    let clamped_offset = display_offset.min(history);
    if clamped_offset > 0 {
        return clamped_offset.saturating_add(usize::from(max_row0));
    }
    usize::from(max_row0.saturating_sub(row0.min(max_row0)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct VerticalFollowState {
    pub(super) row0: u16,
    pub(super) v_follow: bool,
    pub(super) last_generation: u64,
    pub(super) last_visible_rows: u16,
    pub(super) had_overflow: bool,
}

impl Default for VerticalFollowState {
    fn default() -> Self {
        Self {
            row0: 0,
            v_follow: true,
            last_generation: 0,
            last_visible_rows: 0,
            had_overflow: false,
        }
    }
}

/// Pure vertical-follow transition for one rendered Terminal view frame.
///
/// Unlike horizontal follow, vertical follow tracks program output while
/// `v_follow` is on and `display_offset == 0`, reading `cursor_row` regardless
/// of cursor shape (`CursorShape::Hidden` included) and applying [`band_move`]
/// with the 4-row margin. A key or paste from the person (`input_reattach`)
/// turns `v_follow` back on (with the caller resetting `display_offset` to 0
/// first). Never requests an extra repaint.
#[must_use]
pub(super) fn vertical_follow_step(
    mut state: VerticalFollowState,
    visible_rows: u16,
    max_row0: u16,
    cursor_row: u16,
    display_offset: usize,
    input_reattach: bool,
    generation: u64,
) -> VerticalFollowState {
    if max_row0 == 0 {
        return VerticalFollowState {
            row0: 0,
            v_follow: true,
            last_generation: generation,
            last_visible_rows: 0,
            had_overflow: false,
        };
    }

    state.row0 = state.row0.min(max_row0);
    let first_overflow = !state.had_overflow;
    let gen_changed = !first_overflow && generation != state.last_generation;
    let vis_changed = !first_overflow && visible_rows != state.last_visible_rows;
    state.had_overflow = true;

    if input_reattach {
        state.v_follow = true;
    }

    if display_offset > 0 {
        state.row0 = 0;
    } else if state.v_follow && (first_overflow || input_reattach || gen_changed || vis_changed) {
        state.row0 = band_move(state.row0, visible_rows, max_row0, cursor_row);
    }

    state.last_generation = generation;
    state.last_visible_rows = visible_rows;
    state
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum VerticalReattach {
    /// Never re-enable `v_follow` (search jumps, `ScrollToTop`).
    Never,
    /// Re-enable `v_follow` only if already detached and the scroll lands inside
    /// the live cursor's follow band.
    IfLandedOnTarget,
    /// Explicit jump to bottom (`Shift+End`): re-enable `v_follow` if landing
    /// inside the live cursor's follow band (including full-screen bottom).
    OnBottomCommand,
}

/// Pure horizontal-follow transition for one rendered Terminal view frame.
///
/// Only the person's key/paste input (`armed_now`) or the first Terminal view
/// frame with horizontal overflow (`!state.had_overflow`) moves `col0` toward
/// `cursor_col` (regardless of cursor visibility). While armed by input, each
/// subsequent frame with new terminal output re-samples `cursor_col` and
/// requests one follow-up frame so the first quiet frame after output disarms
/// follow cleanly without a timer. Program output alone never changes `col0`.
#[must_use]
pub(super) fn follow_step(
    mut state: HorizontalFollowState,
    visible_cols: u16,
    max_col0: u16,
    cursor_col: u16,
    armed_now: bool,
    generation: u64,
) -> FollowStepOutcome {
    if max_col0 == 0 {
        return FollowStepOutcome {
            state: HorizontalFollowState {
                col0: 0,
                h_armed: false,
                armed_saw_output: false,
                last_generation: generation,
                had_overflow: false,
            },
            request_repaint: false,
        };
    }

    state.col0 = state.col0.min(max_col0);
    let first_overflow = !state.had_overflow;
    let gen_changed = !first_overflow && generation != state.last_generation;
    state.had_overflow = true;

    if armed_now {
        state.h_armed = true;
        state.armed_saw_output = false;
    }

    let mut request_repaint = false;
    if first_overflow && !armed_now {
        state.col0 = band_move(state.col0, visible_cols, max_col0, cursor_col);
        state.h_armed = false;
        state.armed_saw_output = false;
    } else if state.h_armed {
        if armed_now || gen_changed {
            state.col0 = band_move(state.col0, visible_cols, max_col0, cursor_col);
            if gen_changed {
                state.armed_saw_output = true;
                request_repaint = true;
            }
        } else if state.armed_saw_output {
            state.h_armed = false;
            state.armed_saw_output = false;
        }
    }

    state.last_generation = generation;
    FollowStepOutcome { state, request_repaint }
}

/// How the last frame drew the grid of a terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GridDraw {
    /// The grid has the size that this frame gives it.
    SizeStays,
    /// The frame gives the grid another size, and a later frame does the change.
    SizeWaits,
}

/// Per-panel UI scroll and follow state. Lives in `PanelRenderCaches` as a
/// sibling of `terminal_grid_cache` so terminal output invalidation does not
/// reset manual scroll offsets.
#[derive(Clone, Debug, Default)]
pub(crate) struct TerminalScrollState {
    horizontal: HorizontalFollowState,
    vertical: VerticalFollowState,
    last: Option<GridViewport>,
    pending_external_arm: bool,
    measured_cells: [Option<MeasuredCellCache>; 2],
    input_marks: super::input_marks::InputMarksState,
    grid_draw: Option<GridDraw>,
}

impl TerminalScrollState {
    #[inline]
    #[must_use]
    pub(crate) const fn col0(&self) -> u16 {
        self.horizontal.col0
    }

    #[inline]
    #[must_use]
    pub(crate) const fn row0(&self) -> u16 {
        self.vertical.row0
    }

    #[inline]
    #[must_use]
    pub(super) const fn offsets(&self) -> GridOffsets {
        GridOffsets {
            row0: self.vertical.row0,
            col0: self.horizontal.col0,
        }
    }

    #[cfg(test)]
    #[inline]
    #[must_use]
    pub(super) const fn last_viewport(&self) -> Option<GridViewport> {
        self.last
    }

    #[inline]
    pub(super) fn set_last_viewport(&mut self, viewport: GridViewport) {
        self.last = Some(viewport);
    }

    #[inline]
    #[must_use]
    pub(crate) fn last_viewport_cell(&self) -> Option<Vec2> {
        self.last.map(|viewport| viewport.cell)
    }

    #[inline]
    #[must_use]
    pub(crate) fn last_max_col0(&self) -> u16 {
        self.last.map_or(0, |viewport| viewport.max_col0)
    }

    #[inline]
    #[must_use]
    pub(crate) fn last_max_row0(&self) -> u16 {
        self.last.map_or(0, |viewport| viewport.max_row0)
    }

    #[inline]
    #[must_use]
    pub(crate) fn combined_vertical_position(&self, display_offset: usize, history: usize) -> usize {
        vertical_to_combined(display_offset, self.vertical.row0, history, self.last_max_row0())
    }

    /// Marks that the panel rendered a non-terminal view (such as Conversation
    /// view) so returning to Terminal view with overflow positions once.
    pub(crate) fn note_non_terminal_view(&mut self) {
        self.horizontal.had_overflow = false;
        self.horizontal.h_armed = false;
        self.horizontal.armed_saw_output = false;
        self.vertical.row0 = 0;
        self.vertical.v_follow = true;
        self.vertical.had_overflow = false;
        self.vertical.last_visible_rows = 0;
        self.last = None;
    }

    pub(super) fn note_grid_draw(&mut self) {
        self.grid_draw = Some(GridDraw::SizeStays);
    }

    /// Does nothing when only the size of a Conversation view changes, because that draws no terminal.
    pub(super) fn note_grid_size_waits(&mut self) {
        self.grid_draw = self.grid_draw.map(|_| GridDraw::SizeWaits);
    }

    /// The last draw since the previous call, or `None` when no window drew this terminal.
    pub(crate) fn take_grid_draw(&mut self) -> Option<GridDraw> {
        self.grid_draw.take()
    }

    /// Arms follow from an out-of-band paste write (primary selection or
    /// clipboard image paste) delivered to this panel outside keyboard input.
    pub(crate) fn arm_external_input(&mut self) {
        self.pending_external_arm = true;
    }

    pub(super) fn take_external_arm(&mut self) -> bool {
        std::mem::take(&mut self.pending_external_arm)
    }

    pub(super) fn input_marks_mut(&mut self) -> &mut super::input_marks::InputMarksState {
        &mut self.input_marks
    }

    /// Returns whether step 4 needs to lock the terminal grid to read
    /// `cursor.point.column` on this frame.
    #[inline]
    #[must_use]
    pub(super) fn needs_cursor_sample(&self, max_col0: u16, armed_now: bool, generation: u64) -> bool {
        if max_col0 == 0 {
            return false;
        }
        let first_overflow = !self.horizontal.had_overflow;
        let gen_changed = !first_overflow && generation != self.horizontal.last_generation;
        first_overflow || armed_now || (self.horizontal.h_armed && gen_changed)
    }

    /// Returns whether step 4 needs to lock the terminal grid to read
    /// `cursor.point.line` and `display_offset` for vertical follow on this frame.
    #[inline]
    #[must_use]
    pub(super) fn needs_vertical_cursor_sample(
        &self,
        visible_rows: u16,
        max_row0: u16,
        input_reattach: bool,
        generation: u64,
    ) -> bool {
        if max_row0 == 0 {
            return false;
        }
        if input_reattach {
            return true;
        }
        if !self.vertical.v_follow {
            return false;
        }
        let first_overflow = !self.vertical.had_overflow;
        let gen_changed = !first_overflow && generation != self.vertical.last_generation;
        let vis_changed = !first_overflow && visible_rows != self.vertical.last_visible_rows;
        first_overflow || gen_changed || vis_changed
    }

    #[inline]
    #[must_use]
    pub(super) const fn had_overflow(&self) -> bool {
        self.horizontal.had_overflow
    }

    #[inline]
    #[must_use]
    pub(super) const fn had_v_overflow(&self) -> bool {
        self.vertical.had_overflow
    }

    #[cfg(test)]
    #[inline]
    #[must_use]
    pub(crate) const fn v_follow(&self) -> bool {
        self.vertical.v_follow
    }

    pub(super) fn apply_horizontal_follow(
        &mut self,
        visible_cols: u16,
        max_col0: u16,
        cursor_col: u16,
        armed_now: bool,
        generation: u64,
    ) -> bool {
        let outcome = follow_step(
            self.horizontal,
            visible_cols,
            max_col0,
            cursor_col,
            armed_now,
            generation,
        );
        self.horizontal = outcome.state;
        outcome.request_repaint
    }

    pub(super) fn apply_vertical_follow(
        &mut self,
        visible_rows: u16,
        max_row0: u16,
        cursor_row: u16,
        display_offset: usize,
        input_reattach: bool,
        generation: u64,
    ) {
        self.vertical = vertical_follow_step(
            self.vertical,
            visible_rows,
            max_row0,
            cursor_row,
            display_offset,
            input_reattach,
            generation,
        );
    }

    /// Manual horizontal scroll by `delta_cols` (positive moves right,
    /// negative moves left). Always disarms follow.
    pub(super) fn scroll_manual_columns(&mut self, delta_cols: i32, max_col0: u16) -> bool {
        let current = i32::from(self.horizontal.col0.min(max_col0));
        let next = u16::try_from(current.saturating_add(delta_cols).clamp(0, i32::from(max_col0))).unwrap_or(0);
        self.set_manual_col0(next, max_col0)
    }

    /// Manual horizontal scroll to an absolute column offset. Always disarms
    /// follow.
    pub(super) fn set_manual_col0(&mut self, target_col0: u16, max_col0: u16) -> bool {
        let next = target_col0.min(max_col0);
        let changed = next != self.horizontal.col0;
        self.horizontal.col0 = next;
        self.horizontal.h_armed = false;
        self.horizontal.armed_saw_output = false;
        changed
    }

    #[cfg(test)]
    pub(crate) fn set_manual_col0_for_test(&mut self, target_col0: u16, max_col0: u16) -> bool {
        self.set_manual_col0(target_col0, max_col0)
    }

    #[cfg(test)]
    pub(crate) fn set_manual_row0_for_test(&mut self, target_row0: u16, max_row0: u16) -> bool {
        let next = target_row0.min(max_row0);
        let changed = next != self.vertical.row0;
        self.vertical.row0 = next;
        self.vertical.v_follow = false;
        self.vertical.had_overflow = max_row0 > 0;
        changed
    }

    /// Memoized cell measurement keyed by `(font_size.to_bits(), atlas_epoch)`.
    /// Keeps two slots so a step-down probe in Case C never thrashes the cache
    /// on subsequent still frames.
    pub(super) fn measure_cell_cached(
        &mut self,
        ctx: &Context,
        font_size: f32,
        measure: impl FnOnce(f32) -> Vec2,
    ) -> Vec2 {
        let font_size_bits = font_size.to_bits();
        let atlas_epoch = crate::typeface::font_atlas_epoch(ctx);
        for slot in self.measured_cells.iter().flatten() {
            if slot.font_size_bits == font_size_bits && slot.atlas_epoch == atlas_epoch {
                return Vec2::new(f32::from_bits(slot.cell_x_bits), f32::from_bits(slot.cell_y_bits));
            }
        }
        let measured = measure(font_size);
        let entry = MeasuredCellCache {
            font_size_bits,
            atlas_epoch,
            cell_x_bits: measured.x.to_bits(),
            cell_y_bits: measured.y.to_bits(),
        };
        self.measured_cells[1] = self.measured_cells[0];
        self.measured_cells[0] = Some(entry);
        measured
    }
}

/// Reset scrollback to `0` when keyboard or paste input re-attaches vertical
/// follow in a short panel. Sole helper outside [`set_rows_raw`] that writes
/// `Terminal::set_scrollback`.
pub(super) fn reset_scrollback_for_input(terminal: &mut Terminal) {
    terminal.set_scrollback(0);
}

/// Relative combined vertical scroll (`delta > 0` scrolls up toward older
/// lines; `delta < 0` scrolls down toward newer lines). Updates both
/// `Terminal::set_scrollback` and `TerminalScrollState::row0` / `v_follow`.
pub(super) fn scroll_rows(
    terminal: &mut Terminal,
    scroll_state: Option<&mut TerminalScrollState>,
    viewport: &mut GridViewport,
    delta: i32,
) -> bool {
    let changed = scroll_rows_raw(terminal, scroll_state, viewport.visible.rows, viewport.max_row0, delta);
    if let Some(next_row0) = changed.next_row0 {
        *viewport = viewport.with_row0(next_row0);
    }
    changed.moved
}

/// Relative combined vertical scroll when the caller may not have an active
/// [`GridViewport`] (for example local keyboard scroll commands).
pub(super) fn scroll_rows_optional_viewport(
    terminal: &mut Terminal,
    scroll_state: Option<&mut TerminalScrollState>,
    viewport: Option<&mut GridViewport>,
    delta: i32,
) -> bool {
    let (visible_rows, max_row0) = viewport
        .as_deref()
        .map_or((terminal.rows(), 0), |vp| (vp.visible.rows, vp.max_row0));
    let outcome = scroll_rows_raw(terminal, scroll_state, visible_rows, max_row0, delta);
    if let (Some(vp), Some(next_row0)) = (viewport, outcome.next_row0) {
        *vp = vp.with_row0(next_row0);
    }
    outcome.moved
}

/// Set the combined vertical scroll position `target_v` (`0..=history + max_row0`).
pub(super) fn set_rows(
    terminal: &mut Terminal,
    scroll_state: Option<&mut TerminalScrollState>,
    viewport: &mut GridViewport,
    target_v: usize,
    reattach: VerticalReattach,
) -> bool {
    let outcome = set_rows_raw(
        terminal,
        scroll_state,
        viewport.visible.rows,
        viewport.max_row0,
        target_v,
        reattach,
    );
    if let Some(next_row0) = outcome.next_row0 {
        *viewport = viewport.with_row0(next_row0);
    }
    outcome.moved
}

/// Set the combined vertical scroll position when the caller may not have an
/// active [`GridViewport`].
pub(super) fn set_rows_optional_viewport(
    terminal: &mut Terminal,
    scroll_state: Option<&mut TerminalScrollState>,
    viewport: Option<&mut GridViewport>,
    target_v: usize,
    reattach: VerticalReattach,
) -> bool {
    let (visible_rows, max_row0) = viewport
        .as_deref()
        .map_or((terminal.rows(), 0), |vp| (vp.visible.rows, vp.max_row0));
    let outcome = set_rows_raw(terminal, scroll_state, visible_rows, max_row0, target_v, reattach);
    if let (Some(vp), Some(next_row0)) = (viewport, outcome.next_row0) {
        *vp = vp.with_row0(next_row0);
    }
    outcome.moved
}

/// Center a search match row (`line_index` within `snapshot_total` oldest-to-newest
/// lines) inside the panel's visible row window via the combined vertical position.
/// Keeps `v_follow` disabled so the jumped-to row remains visible.
pub(crate) fn scroll_terminal_to_search_match(
    terminal: &mut Terminal,
    scroll_state: Option<&mut TerminalScrollState>,
    line_index: usize,
    snapshot_total: usize,
) {
    let (visible_rows, max_row0) = scroll_state
        .as_deref()
        .and_then(|state| state.last)
        .map_or((terminal.rows(), 0), |vp| (vp.visible.rows, vp.max_row0));
    let visible = usize::from(visible_rows.max(1));
    let lines_from_bottom = snapshot_total.saturating_sub(1).saturating_sub(line_index);
    let target_v = if lines_from_bottom < visible {
        0
    } else {
        lines_from_bottom.saturating_sub(visible / 2)
    };
    let _ = set_rows_raw(
        terminal,
        scroll_state,
        visible_rows,
        max_row0,
        target_v,
        VerticalReattach::Never,
    );
}

/// Restore a combined vertical scroll position (`0..=history + max_row0`)
/// saved before a search jump.
pub(crate) fn scroll_terminal_to_rows_from_bottom(
    terminal: &mut Terminal,
    scroll_state: Option<&mut TerminalScrollState>,
    rows_from_bottom: usize,
) {
    let (visible_rows, max_row0) = scroll_state
        .as_deref()
        .and_then(|state| state.last)
        .map_or((terminal.rows(), 0), |vp| (vp.visible.rows, vp.max_row0));
    let _ = set_rows_raw(
        terminal,
        scroll_state,
        visible_rows,
        max_row0,
        rows_from_bottom,
        VerticalReattach::IfLandedOnTarget,
    );
}

struct VerticalWriteOutcome {
    moved: bool,
    next_row0: Option<u16>,
}

fn scroll_rows_raw(
    terminal: &mut Terminal,
    scroll_state: Option<&mut TerminalScrollState>,
    visible_rows: u16,
    max_row0: u16,
    delta: i32,
) -> VerticalWriteOutcome {
    if delta == 0 {
        return VerticalWriteOutcome {
            moved: false,
            next_row0: None,
        };
    }
    let history = terminal.history_size();
    let before_offset = terminal.scrollback();
    let before_row0 = scroll_state.as_deref().map_or(0, |state| state.row0().min(max_row0));
    let before_v = vertical_to_combined(before_offset, before_row0, history, max_row0);
    let limit = history.saturating_add(usize::from(max_row0));
    let step = usize::try_from(delta.unsigned_abs()).unwrap_or(usize::MAX);
    let target_v = if delta > 0 {
        before_v.saturating_add(step).min(limit)
    } else {
        before_v.saturating_sub(step)
    };
    set_rows_raw(
        terminal,
        scroll_state,
        visible_rows,
        max_row0,
        target_v,
        VerticalReattach::IfLandedOnTarget,
    )
}

fn set_rows_raw(
    terminal: &mut Terminal,
    scroll_state: Option<&mut TerminalScrollState>,
    visible_rows: u16,
    max_row0: u16,
    target_v: usize,
    reattach: VerticalReattach,
) -> VerticalWriteOutcome {
    let history = terminal.history_size();
    let before_offset = terminal.scrollback();
    let before_row0 = scroll_state.as_deref().map_or(0, |state| state.row0().min(max_row0));
    let (next_offset, next_row0) = combined_to_vertical(target_v, history, max_row0);
    terminal.set_scrollback(next_offset);
    let actual_offset = terminal.scrollback();
    let moved = actual_offset != before_offset || next_row0 != before_row0;

    let updated_row0 = if let Some(state) = scroll_state {
        let was_following = state.vertical.v_follow;
        state.vertical.row0 = next_row0;
        if max_row0 == 0 {
            state.vertical.v_follow = true;
            state.vertical.had_overflow = false;
        } else {
            state.vertical.had_overflow = true;
            // Follow turns off only when the view goes into scrollback or leaves
            // the cursor band. A write that does not move the view keeps it.
            let landed_in_band = actual_offset == 0 && {
                let cursor_row = terminal
                    .with_renderable_content(|content| u16::try_from(content.cursor.point.line.0.max(0)).unwrap_or(0));
                band_move(next_row0, visible_rows, max_row0, cursor_row) == next_row0
            };
            state.vertical.v_follow = match reattach {
                VerticalReattach::Never => false,
                VerticalReattach::IfLandedOnTarget => landed_in_band || (!moved && was_following),
                VerticalReattach::OnBottomCommand => landed_in_band,
            };
        }
        Some(state.vertical.row0)
    } else {
        None
    };

    VerticalWriteOutcome {
        moved,
        next_row0: updated_row0,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FollowStepOutcome, GridDraw, HorizontalFollowState, TerminalScrollState, VerticalFollowState, band_move,
        combined_to_vertical, follow_step, vertical_follow_step, vertical_to_combined,
    };

    const TRACE_VISIBLE_COLS: u16 = 74;
    const TRACE_MAX_COL0: u16 = 46;
    const TRACE_MARGIN: u16 = 4;

    struct TraceChunk {
        t_ms: u64,
        phase: String,
        cursor_shape: String,
        col: u16,
    }

    fn load_trace(raw: &str) -> Vec<TraceChunk> {
        raw.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let value: serde_json::Value = serde_json::from_str(line).expect("valid trace jsonl");
                TraceChunk {
                    t_ms: value["t_ms"].as_u64().expect("t_ms"),
                    phase: value["phase"].as_str().expect("phase").to_owned(),
                    cursor_shape: value["cursor_shape"].as_str().expect("cursor_shape").to_owned(),
                    col: u16::try_from(value["col"].as_u64().expect("col")).expect("col u16"),
                }
            })
            .collect()
    }

    fn claude_trace() -> Vec<TraceChunk> {
        load_trace(include_str!("testdata/claude-alacritty-cursor-trace.jsonl"))
    }

    fn codex_trace() -> Vec<TraceChunk> {
        load_trace(include_str!("testdata/codex-alacritty-cursor-trace.jsonl"))
    }

    #[test]
    fn a_size_that_waits_counts_only_for_a_drawn_grid() {
        let mut state = TerminalScrollState::default();
        state.note_grid_size_waits();
        assert_eq!(state.take_grid_draw(), None);
        state.note_grid_draw();
        assert_eq!(state.take_grid_draw(), Some(GridDraw::SizeStays));
        state.note_grid_draw();
        state.note_grid_size_waits();
        assert_eq!(state.take_grid_draw(), Some(GridDraw::SizeWaits));
        assert_eq!(state.take_grid_draw(), None);
    }

    #[test]
    fn band_move_table() {
        // M = min(4, (visible - 1) / 2): 0 for 1 and 2, 4 for 9 and 74.
        assert_eq!(band_move(0, 1, 10, 5), 5);
        assert_eq!(band_move(5, 1, 10, 5), 5);

        assert_eq!(band_move(0, 2, 10, 0), 0);
        assert_eq!(band_move(0, 2, 10, 1), 0);
        assert_eq!(band_move(0, 2, 10, 2), 1);
        assert_eq!(band_move(5, 2, 10, 5), 5);
        assert_eq!(band_move(5, 2, 10, 4), 4);

        // visible = 9 => M = 4, band is exact center cell (col0 + 4).
        assert_eq!(band_move(0, 9, 20, 4), 0);
        assert_eq!(band_move(0, 9, 20, 5), 1);
        assert_eq!(band_move(10, 9, 20, 14), 10);
        assert_eq!(band_move(10, 9, 20, 13), 9);

        // visible = 74, max_col0 = 46 => M = 4; inside band is [col0 + 4, col0 + 69].
        assert_eq!(band_move(0, 74, 46, 69), 0);
        assert_eq!(band_move(0, 74, 46, 70), 1);
        assert_eq!(band_move(10, 74, 46, 14), 10);
        assert_eq!(band_move(10, 74, 46, 13), 9);
        assert_eq!(band_move(10, 74, 46, 79), 10);
        assert_eq!(band_move(10, 74, 46, 80), 11);
        assert_eq!(band_move(40, 74, 46, 2), 0);
        assert_eq!(band_move(0, 74, 46, 119), 46);

        // max_col0 = 0 always returns 0.
        assert_eq!(band_move(12, 74, 0, 100), 0);
    }

    #[test]
    fn trace_replay_typing_keeps_caret_in_window() {
        for (name, trace, expect_all_hidden) in [("claude", claude_trace(), true), ("codex", codex_trace(), false)] {
            let mut state = HorizontalFollowState {
                col0: 0,
                h_armed: false,
                armed_saw_output: false,
                last_generation: 0,
                had_overflow: true,
            };
            let mut generation = 0_u64;
            let mut prev_col0 = 0_u16;
            let mut typing_count = 0_usize;

            for chunk in trace.iter().filter(|c| c.phase == "typing") {
                typing_count += 1;
                if expect_all_hidden {
                    assert_eq!(chunk.cursor_shape, "Hidden", "{name} typing chunk must be hidden");
                }
                // Key frame arms before the typing echo arrives.
                let key_step = follow_step(state, TRACE_VISIBLE_COLS, TRACE_MAX_COL0, chunk.col, true, generation);
                state = key_step.state;
                generation += 1;
                let echo_step = follow_step(state, TRACE_VISIBLE_COLS, TRACE_MAX_COL0, chunk.col, false, generation);
                state = echo_step.state;

                let left_bound = state.col0 + TRACE_MARGIN;
                let right_bound = state.col0 + TRACE_VISIBLE_COLS - 1 - TRACE_MARGIN;
                let in_band_or_at_limit = (chunk.col >= left_bound || state.col0 == 0)
                    && (chunk.col <= right_bound || state.col0 == TRACE_MAX_COL0);
                assert!(
                    in_band_or_at_limit,
                    "{name}: caret col {} outside band [{left_bound}, {right_bound}] at col0={}",
                    chunk.col, state.col0
                );
                assert!(
                    state.col0 >= prev_col0,
                    "{name}: col0 decreased from {prev_col0} to {}",
                    state.col0
                );
                assert!(
                    state.col0 - prev_col0 <= 1,
                    "{name}: col0 jumped by more than 1 ({prev_col0} -> {})",
                    state.col0
                );
                prev_col0 = state.col0;
            }

            assert!(typing_count > 100, "{name} expected > 100 typing chunks");
            assert_eq!(state.col0, 40, "{name} must finish typing at col0=40");
        }
    }

    #[test]
    fn trace_replay_streaming_never_moves_without_input() {
        for (name, trace) in [("claude", claude_trace()), ("codex", codex_trace())] {
            for start_col0 in [0_u16, 30] {
                let mut state = HorizontalFollowState {
                    col0: start_col0,
                    h_armed: false,
                    armed_saw_output: false,
                    last_generation: 100,
                    had_overflow: true,
                };
                let mut generation = 100_u64;
                let mut streaming_count = 0_usize;

                for chunk in trace.iter().filter(|c| c.phase == "streaming") {
                    streaming_count += 1;
                    for col in [chunk.col, 119] {
                        generation += 1;
                        let outcome = follow_step(state, TRACE_VISIBLE_COLS, TRACE_MAX_COL0, col, false, generation);
                        state = outcome.state;
                        assert_eq!(
                            state.col0, start_col0,
                            "{name} start={start_col0}: streaming moved col0 at col={col}"
                        );
                        assert!(
                            !outcome.request_repaint,
                            "{name} start={start_col0}: disarmed streaming requested repaint"
                        );
                    }
                }
                assert!(streaming_count >= 12, "{name} expected streaming chunks");
            }
        }
    }

    #[test]
    fn trace_replay_enter_returns_to_caret() {
        for (name, trace, expected_change_idx) in [("claude", claude_trace(), 123_usize), ("codex", codex_trace(), 172)]
        {
            for insert_quiet_on_gap in [true, false] {
                let streaming: Vec<(usize, &TraceChunk)> = trace
                    .iter()
                    .enumerate()
                    .filter(|(_, chunk)| chunk.phase == "streaming")
                    .collect();
                assert!(!streaming.is_empty());

                let mut state = HorizontalFollowState {
                    col0: 40,
                    h_armed: false,
                    armed_saw_output: false,
                    last_generation: 500,
                    had_overflow: true,
                };
                let mut generation = 500_u64;
                // Arm once before the first streaming chunk (Enter key frame).
                let arm_step = follow_step(state, TRACE_VISIBLE_COLS, TRACE_MAX_COL0, 109, true, generation);
                state = arm_step.state;
                assert_eq!(state.col0, 40);

                let mut changes = Vec::new();
                for (pos, &(idx, chunk)) in streaming.iter().enumerate() {
                    generation += 1;
                    let before = state.col0;
                    let step = follow_step(state, TRACE_VISIBLE_COLS, TRACE_MAX_COL0, chunk.col, false, generation);
                    state = step.state;
                    if state.col0 != before {
                        changes.push((idx, before, state.col0));
                    }

                    let gap_gt_16 = streaming
                        .get(pos + 1)
                        .is_some_and(|(_, next)| next.t_ms.saturating_sub(chunk.t_ms) > 16);
                    if insert_quiet_on_gap && gap_gt_16 {
                        let before_quiet = state.col0;
                        let quiet =
                            follow_step(state, TRACE_VISIBLE_COLS, TRACE_MAX_COL0, chunk.col, false, generation);
                        state = quiet.state;
                        assert_eq!(state.col0, before_quiet);
                        assert!(!quiet.request_repaint);
                    }
                }

                // Final quiet frame after the phase ends must disarm with zero repaint.
                let final_col = streaming.last().expect("streaming chunk").1.col;
                let final_quiet = follow_step(state, TRACE_VISIBLE_COLS, TRACE_MAX_COL0, final_col, false, generation);
                assert!(!final_quiet.state.h_armed);
                assert!(!final_quiet.request_repaint);
                assert_eq!(final_quiet.state.col0, 0);
                assert_eq!(
                    changes,
                    vec![(expected_change_idx, 40, 0)],
                    "{name} schedule quiet_on_gap={insert_quiet_on_gap}"
                );
            }
        }
    }

    #[test]
    fn armed_transient_is_corrected_by_next_batch() {
        let initial = HorizontalFollowState {
            col0: 0,
            h_armed: false,
            armed_saw_output: false,
            last_generation: 10,
            had_overflow: true,
        };
        let s1 = follow_step(initial, TRACE_VISIBLE_COLS, TRACE_MAX_COL0, 2, true, 10);
        assert!(s1.state.h_armed);
        assert!(!s1.request_repaint);

        // Transient split at col 119 while armed moves to 46 and requests one frame.
        let s2 = follow_step(s1.state, TRACE_VISIBLE_COLS, TRACE_MAX_COL0, 119, false, 11);
        assert_eq!(s2.state.col0, 46);
        assert!(s2.state.h_armed);
        assert!(s2.state.armed_saw_output);
        assert!(s2.request_repaint);

        // Next batch restores caret to col 2; still armed so view returns to 0.
        let s3 = follow_step(s2.state, TRACE_VISIBLE_COLS, TRACE_MAX_COL0, 2, false, 12);
        assert_eq!(s3.state.col0, 0);
        assert!(s3.state.h_armed);
        assert!(s3.request_repaint);

        // Quiet frame disarms cleanly without requesting another repaint.
        let s4 = follow_step(s3.state, TRACE_VISIBLE_COLS, TRACE_MAX_COL0, 2, false, 12);
        assert_eq!(s4.state.col0, 0);
        assert!(!s4.state.h_armed);
        assert!(!s4.request_repaint);
    }

    #[test]
    fn key_without_echo_moves_in_key_frame() {
        let scrolled = HorizontalFollowState {
            col0: 30,
            h_armed: false,
            armed_saw_output: false,
            last_generation: 25,
            had_overflow: true,
        };
        let FollowStepOutcome { state, request_repaint } =
            follow_step(scrolled, TRACE_VISIBLE_COLS, TRACE_MAX_COL0, 2, true, 25);
        assert_eq!(state.col0, 0, "view moves to caret immediately in the key frame");
        assert!(!request_repaint, "key with no output requests zero repaints");
        assert!(state.h_armed);

        // Idle frames with no output stay quiet (zero repaints).
        let quiet = follow_step(state, TRACE_VISIBLE_COLS, TRACE_MAX_COL0, 2, false, 25);
        assert_eq!(quiet.state.col0, 0);
        assert!(!quiet.request_repaint);
    }

    #[test]
    fn manual_scroll_disarms_and_key_rearms() {
        let mut state = TerminalScrollState::default();
        assert!(!state.apply_horizontal_follow(TRACE_VISIBLE_COLS, TRACE_MAX_COL0, 2, false, 1));
        assert_eq!(state.col0(), 0);

        // Arm via key, then manually scroll right: manual scroll disarms immediately.
        assert!(!state.apply_horizontal_follow(TRACE_VISIBLE_COLS, TRACE_MAX_COL0, 2, true, 1));
        assert!(state.scroll_manual_columns(25, TRACE_MAX_COL0));
        assert_eq!(state.col0(), 25);

        // Program output while disarmed must keep manual offset 25.
        assert!(!state.apply_horizontal_follow(TRACE_VISIBLE_COLS, TRACE_MAX_COL0, 2, false, 2));
        assert_eq!(state.col0(), 25);

        // Next key re-arms and immediately brings caret back into view.
        assert!(!state.apply_horizontal_follow(TRACE_VISIBLE_COLS, TRACE_MAX_COL0, 2, true, 2));
        assert_eq!(state.col0(), 0);
    }

    #[test]
    fn first_overflow_frame_arms_once() {
        let mut state = TerminalScrollState::default();
        // First overflow frame positions the view to the caret once with zero repaint.
        assert!(!state.apply_horizontal_follow(TRACE_VISIBLE_COLS, TRACE_MAX_COL0, 90, false, 15));
        assert_eq!(state.col0(), 21);

        // Next output without input must NOT move the view.
        assert!(!state.apply_horizontal_follow(TRACE_VISIBLE_COLS, TRACE_MAX_COL0, 119, false, 16));
        assert_eq!(state.col0(), 21);

        // Switching to Conversation view and back re-enables arm (b) once.
        state.note_non_terminal_view();
        assert!(!state.apply_horizontal_follow(TRACE_VISIBLE_COLS, TRACE_MAX_COL0, 2, false, 16));
        assert_eq!(state.col0(), 0);

        // Widening above floor clears overflow; narrowing below floor arms once again.
        assert!(!state.apply_horizontal_follow(120, 0, 2, false, 17));
        assert_eq!(state.col0(), 0);
        assert!(!state.apply_horizontal_follow(TRACE_VISIBLE_COLS, TRACE_MAX_COL0, 95, false, 18));
        assert_eq!(state.col0(), 26);
        assert!(!state.apply_horizontal_follow(TRACE_VISIBLE_COLS, TRACE_MAX_COL0, 2, false, 19));
        assert_eq!(state.col0(), 26);
    }

    struct NumericVerticalChunk {
        phase: u8,
        cursor_hidden: bool,
        row: u16,
        alt_screen: bool,
        used_height: u16,
    }

    fn load_vertical_trace(raw: &str) -> Vec<NumericVerticalChunk> {
        raw.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                assert!(
                    line.bytes().all(|b| b.is_ascii_digit() || b == b' '),
                    "vertical trace fixture must hold numbers only: {line:?}"
                );
                let nums: Vec<u64> = line
                    .split_ascii_whitespace()
                    .map(|tok| tok.parse::<u64>().expect("u64"))
                    .collect();
                assert_eq!(nums.len(), 8, "expected 8 numeric columns");
                NumericVerticalChunk {
                    phase: u8::try_from(nums[1]).expect("phase"),
                    cursor_hidden: nums[2] != 0,
                    row: u16::try_from(nums[3]).expect("row"),
                    alt_screen: nums[5] != 0,
                    used_height: u16::try_from(nums[6]).expect("used_height"),
                }
            })
            .collect()
    }

    #[test]
    fn combined_vertical_position_table() {
        const SCROLLBACK_CAP: usize = 10_000;
        for history in [0_usize, 15, SCROLLBACK_CAP] {
            for visible_rows in [1_u16, 12, 29, 30, 31] {
                let grid_rows = visible_rows.max(30);
                let max_row0 = grid_rows - visible_rows;
                let limit = history + usize::from(max_row0);

                let mut samples = vec![0_usize, 1, usize::from(max_row0), limit, limit + 25];
                if max_row0 > 0 {
                    samples.push(usize::from(max_row0 - 1));
                    samples.push(usize::from(max_row0) / 2);
                }
                if history > 0 {
                    samples.push(usize::from(max_row0) + 1);
                    samples.push(limit.saturating_sub(1));
                }

                for v in samples {
                    let expected_v = v.min(limit);
                    let (display_offset, row0) = combined_to_vertical(v, history, max_row0);
                    assert!(display_offset <= history);
                    assert!(row0 <= max_row0);
                    if display_offset > 0 {
                        assert_eq!(row0, 0, "scrollback offset must imply row0 == 0");
                    }
                    if expected_v <= usize::from(max_row0) {
                        assert_eq!(display_offset, 0);
                        assert_eq!(usize::from(max_row0 - row0), expected_v);
                    } else {
                        assert_eq!(row0, 0);
                        assert_eq!(display_offset, expected_v - usize::from(max_row0));
                    }
                    assert_eq!(
                        vertical_to_combined(display_offset, row0, history, max_row0),
                        expected_v,
                        "round-trip failed for history={history} visible={visible_rows} v={v}"
                    );
                }
            }
        }
    }

    #[test]
    fn vertical_follow_rules() {
        let mut state = VerticalFollowState::default();
        assert!(state.v_follow, "v_follow defaults to true");

        // First overflow frame positions view to cursor row (even when hidden).
        state = vertical_follow_step(state, 12, 18, 6, 0, false, 1);
        assert_eq!(state.row0, 0);
        assert!(state.v_follow);

        // Output moving cursor down follows smoothly with 4-row bottom margin.
        state = vertical_follow_step(state, 12, 18, 20, 0, false, 2);
        assert_eq!(state.row0, 13);
        state = vertical_follow_step(state, 12, 18, 25, 0, false, 3);
        assert_eq!(state.row0, 18);

        // Detached follow holds row0 across new output generations.
        state.v_follow = false;
        state.row0 = 4;
        state = vertical_follow_step(state, 12, 18, 25, 0, false, 4);
        assert_eq!(state.row0, 4);
        assert!(!state.v_follow);

        // Input re-attaches follow and returns immediately to the cursor row.
        state = vertical_follow_step(state, 12, 18, 25, 0, true, 4);
        assert!(state.v_follow);
        assert_eq!(state.row0, 18);

        // Non-zero display_offset enforces row0 == 0 and never overrides scrollback.
        state = vertical_follow_step(state, 12, 18, 25, 5, false, 5);
        assert_eq!(state.row0, 0);

        // Shrinking visible_rows while idle (same generation) updates row0 immediately.
        state = vertical_follow_step(state, 12, 18, 24, 0, true, 6);
        assert_eq!(state.row0, 17);
        state = vertical_follow_step(state, 8, 22, 24, 0, false, 6);
        assert_eq!(state.row0, 20);

        // Overflow disappearing resets vertical follow state to defaults.
        state = vertical_follow_step(state, 30, 0, 24, 0, false, 7);
        assert_eq!(state.row0, 0);
        assert!(state.v_follow);
        assert!(!state.had_overflow);
    }

    #[test]
    fn trace_replay_vertical_follow_keeps_input_and_output_visible() {
        const VISIBLE_ROWS: u16 = 12;
        const MAX_ROW0: u16 = 18;

        for (name, raw, expect_all_active_hidden) in [
            ("claude", include_str!("testdata/claude-vertical-trace.txt"), true),
            ("codex", include_str!("testdata/codex-vertical-trace.txt"), false),
        ] {
            let trace = load_vertical_trace(raw);
            assert!(trace.len() > 400, "{name} expected full multi-phase trace");

            let mut state = VerticalFollowState::default();
            let mut generation = 0_u64;
            let mut stream_prev_row0: Option<u16> = None;
            let mut stream_backward_jumps = 0_usize;
            let mut stream_chunks = 0_usize;
            let mut perm_chunks = 0_usize;
            let mut perm_saw_hidden = false;

            for (idx, chunk) in trace.iter().enumerate() {
                assert!(!chunk.alt_screen, "{name} chunk {idx} must stay off alt-screen");
                if expect_all_active_hidden && chunk.phase >= 2 {
                    assert!(chunk.cursor_hidden, "{name} active chunk {idx} expected hidden cursor");
                }
                generation += 1;
                state = vertical_follow_step(state, VISIBLE_ROWS, MAX_ROW0, chunk.row, 0, false, generation);
                let visible_end = state.row0 + VISIBLE_ROWS - 1;
                assert!(
                    chunk.row >= state.row0 && chunk.row <= visible_end,
                    "{name} chunk {idx} phase={} cursor row {} outside visible [{}..={visible_end}]",
                    chunk.phase,
                    chunk.row,
                    state.row0
                );

                // Phase 4 = streaming_long: row0 must never jump backward during streaming.
                if chunk.phase == 4 {
                    stream_chunks += 1;
                    if let Some(prev) = stream_prev_row0
                        && state.row0 < prev
                    {
                        stream_backward_jumps += 1;
                    }
                    stream_prev_row0 = Some(state.row0);
                }
                if chunk.phase == 6 {
                    perm_chunks += 1;
                    perm_saw_hidden |= chunk.cursor_hidden;
                }

                // At the end of every phase (last chunk before phase changes or end of trace),
                // verify both cursor row and bottom used content row are in view.
                let is_phase_end = trace.get(idx + 1).is_none_or(|next| next.phase != chunk.phase);
                if is_phase_end && chunk.phase >= 2 {
                    let last_used = chunk.used_height.saturating_sub(1);
                    assert!(
                        last_used >= state.row0 && last_used <= visible_end,
                        "{name} phase {} end: last used row {last_used} outside visible [{}..={visible_end}]",
                        chunk.phase,
                        state.row0
                    );
                }
            }

            assert!(stream_chunks >= 50, "{name} expected >= 50 streaming chunks");
            assert_eq!(
                stream_backward_jumps, 0,
                "{name} streaming must have zero backward vertical jumps"
            );
            assert!(perm_chunks > 0, "{name} expected permission prompt chunks");
            assert!(
                perm_saw_hidden,
                "{name} permission prompt relies on reading hidden cursor row"
            );

            // Detached manual scroll holds row0 steady across the entire streaming phase,
            // and a key press re-attaches immediately.
            let mut detached = VerticalFollowState {
                row0: 3,
                v_follow: false,
                last_generation: 1000,
                last_visible_rows: VISIBLE_ROWS,
                had_overflow: true,
            };
            let mut det_gen = 1000_u64;
            let mut last_stream_row = 0_u16;
            for chunk in trace.iter().filter(|c| c.phase == 4) {
                det_gen += 1;
                last_stream_row = chunk.row;
                detached = vertical_follow_step(detached, VISIBLE_ROWS, MAX_ROW0, chunk.row, 0, false, det_gen);
                assert_eq!(detached.row0, 3, "{name} detached scroll must hold during streaming");
            }
            detached = vertical_follow_step(detached, VISIBLE_ROWS, MAX_ROW0, last_stream_row, 0, true, det_gen);
            assert!(detached.v_follow);
            assert!(
                last_stream_row >= detached.row0 && last_stream_row < detached.row0 + VISIBLE_ROWS,
                "{name} input re-attach must bring cursor row {last_stream_row} into view"
            );
        }
    }
}
