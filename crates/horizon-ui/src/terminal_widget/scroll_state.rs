use egui::{Context, Vec2};

use super::grid_viewport::{GridOffsets, GridViewport};

const HORIZONTAL_FOLLOW_MARGIN: i32 = 4;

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

/// Smallest column-offset change that keeps `cursor_col` at least `M` cells
/// inside each edge of `[col0, col0 + visible_cols - 1]`, where
/// `M = min(4, (visible_cols - 1) / 2)`.
#[must_use]
pub(super) fn band_move(col0: u16, visible_cols: u16, max_col0: u16, cursor_col: u16) -> u16 {
    if max_col0 == 0 {
        return 0;
    }
    let visible = i32::from(visible_cols.max(1));
    let margin = HORIZONTAL_FOLLOW_MARGIN.min((visible - 1) / 2);
    let cursor = i32::from(cursor_col);
    let lo = cursor - (visible - 1 - margin);
    let hi = cursor - margin;
    let moved = i32::from(col0).clamp(lo, hi).clamp(0, i32::from(max_col0));
    u16::try_from(moved).unwrap_or(0)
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

/// Per-panel UI scroll and follow state. Lives in `PanelRenderCaches` as a
/// sibling of `terminal_grid_cache` so terminal output invalidation does not
/// reset manual scroll offsets.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct TerminalScrollState {
    horizontal: HorizontalFollowState,
    last: Option<GridViewport>,
    pending_external_arm: bool,
    measured_cells: [Option<MeasuredCellCache>; 2],
}

impl TerminalScrollState {
    #[inline]
    #[must_use]
    pub(crate) const fn col0(&self) -> u16 {
        self.horizontal.col0
    }

    #[inline]
    #[must_use]
    pub(super) const fn offsets(&self) -> GridOffsets {
        GridOffsets {
            row0: 0,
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

    /// Marks that the panel rendered a non-terminal view (such as Conversation
    /// view) so returning to Terminal view with overflow arms once.
    pub(crate) fn note_non_terminal_view(&mut self) {
        self.horizontal.had_overflow = false;
        self.horizontal.h_armed = false;
        self.horizontal.armed_saw_output = false;
        self.last = None;
    }

    /// Arms follow from an out-of-band paste write (primary selection or
    /// clipboard image paste) delivered to this panel outside keyboard input.
    pub(crate) fn arm_external_input(&mut self) {
        self.pending_external_arm = true;
    }

    pub(super) fn take_external_arm(&mut self) -> bool {
        std::mem::take(&mut self.pending_external_arm)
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

    #[inline]
    #[must_use]
    pub(super) const fn had_overflow(&self) -> bool {
        self.horizontal.had_overflow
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

#[cfg(test)]
mod tests {
    use super::{FollowStepOutcome, HorizontalFollowState, TerminalScrollState, band_move, follow_step};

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
}
