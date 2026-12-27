//! Bounded older-history scrollback copying under the terminal lock and
//! off-lock conversion into [`TerminalLine`]s with exact physical row origins.
//!
//! Locking discipline: [`copy_older_history_page_from_term`] acquires no lock of
//! its own (it runs inside [`crate::terminal::Terminal::with_term_lock`]) and
//! routes every grid read (including any live `row_anchor` verification and
//! leading-wrap check) through one [`GridRowReader`] capped at
//! [`conversation_lock_row_budget`]. Unpacking [`FlatRowBuffer`] and joining
//! `WRAPLINE`-connected rows run exclusively on the background conversation
//! worker thread.

use alacritty_terminal::grid::Dimensions as _;
use alacritty_terminal::term::{Term, TermMode};
use horizon_conversation::reader::TerminalLine;

use super::super::extract::{
    CONVERSATION_MAX_CELLS_PER_LINE, conversation_lock_row_budget, convert_history_rows_to_lines, mark_replay_fragment,
};
use super::super::grid_copy::{FlatRowBuffer, GridRowReader, row_is_wrapped, trimmed_row_end};
use super::super::scroll_tracker::row_content_hash;
use crate::terminal::{ClearMark, ReplayStart, Terminal, row_ptr_token};

/// Parameters supplied by [`super::super::ConversationSource`] for copying one
/// bounded older scrollback page under the terminal lock.
#[derive(Clone, Copy, Debug)]
pub(crate) struct OlderPageCopyParams {
    pub(crate) expected_cols: usize,
    pub(crate) tracker_prev_hist: usize,
    pub(crate) tracker_total_hist_pushed: u64,
    pub(crate) tracker_row_anchor: Option<(usize, u64)>,
    pub(crate) terminal_unchanged: bool,
    pub(crate) target_end_hrow: u64,
    pub(crate) stop_at_hrow: Option<u64>,
    pub(crate) max_logical_lines: usize,
}

/// Compact flat buffer of older scrollback rows copied under the terminal lock,
/// handed to the conversation worker thread for unpacking and parsing.
pub(crate) struct OlderPageRawCopy {
    pub(crate) rows_read: usize,
    pub(crate) start_hrow: u64,
    pub(crate) end_hrow: u64,
    pub(crate) leading_partial: bool,
    pub(crate) live_min_surviving_hrow: u64,
    pub(crate) live_total_hist_pushed: u64,
    replay_start: ReplayStart,
    clear_mark: Option<ClearMark>,
    pub(in crate::panel::conversation) rows_rev: FlatRowBuffer,
}

impl OlderPageRawCopy {
    /// Unpack copied rows into chronological [`TerminalLine`]s and their exact
    /// starting physical scrollback row indices. Runs on the worker thread only.
    #[must_use]
    pub(crate) fn into_lines_and_hrows(self) -> (Vec<TerminalLine>, Vec<u64>, u64) {
        let rows = self.rows_rev.into_rows_chronological();
        if rows.is_empty() {
            return (Vec::new(), Vec::new(), self.end_hrow);
        }

        let drop_count = if self.leading_partial {
            let mut count = 0usize;
            while count < rows.len() {
                let wrapped = rows[count].wrapped;
                count += 1;
                if !wrapped {
                    break;
                }
            }
            count
        } else {
            0
        };

        if drop_count >= rows.len() {
            return (Vec::new(), Vec::new(), self.end_hrow);
        }

        let effective_start_hrow = self.start_hrow.saturating_add(drop_count as u64);
        let (mut lines, hrows) = convert_history_rows_to_lines(&rows[drop_count..], effective_start_hrow);
        mark_replay_fragment(&mut lines, self.replay_start);
        if let Some(mark) = &self.clear_mark {
            mark.mark_lines(&mut lines);
        }
        (lines, hrows, self.end_hrow)
    }
}

/// Result of attempting one bounded older-page copy under the terminal lock.
pub(crate) enum OlderPageCopyResult {
    /// Terminal is currently on the alternate screen buffer (0 rows read).
    AlternateScreen,
    /// Terminal resized columns, shrank history, or pushed more rows than the
    /// bounded anchor probe could reconcile; caller should wait for `update()`.
    NeedsSync { rows_read: usize },
    /// No surviving scrollback rows exist above `target_end_hrow`.
    AtGridTop { rows_read: usize },
    /// Bounded older scrollback rows copied and ready for worker unpacking.
    Copied(OlderPageRawCopy),
}

impl OlderPageCopyResult {
    #[must_use]
    pub(crate) fn with_replay_start(mut self, start: ReplayStart) -> Self {
        if let Self::Copied(raw) = &mut self {
            raw.replay_start = start;
        }
        self
    }

    #[must_use]
    pub(crate) fn with_clear_mark(mut self, mark: &ClearMark) -> Self {
        if let Self::Copied(raw) = &mut self {
            raw.clear_mark = Some(mark.clone());
        }
        self
    }

    #[must_use]
    pub(crate) const fn rows_read(&self) -> usize {
        match self {
            Self::AlternateScreen => 0,
            Self::NeedsSync { rows_read } | Self::AtGridTop { rows_read, .. } => *rows_read,
            Self::Copied(raw) => raw.rows_read,
        }
    }
}

/// Copy one bounded older scrollback page from `terminal` under a single
/// bounded lock hold.
#[must_use]
pub(crate) fn extract_older_history_page_raw(terminal: &Terminal, params: OlderPageCopyParams) -> OlderPageCopyResult {
    if terminal.is_synced_mirror_alt_screen() {
        return OlderPageCopyResult::AlternateScreen;
    }
    terminal
        .with_term_lock(|term| copy_older_history_page_from_term(term, params))
        .with_replay_start(terminal.replay_start)
        .with_clear_mark(&terminal.clear_mark)
}

/// Copy up to `params.max_logical_lines` logical older scrollback lines ending
/// strictly before `params.target_end_hrow`, enforcing
/// [`conversation_lock_row_budget`] across every grid read (including live
/// anchor verification and the leading-wrap check).
pub(crate) fn copy_older_history_page_from_term<T>(term: &Term<T>, params: OlderPageCopyParams) -> OlderPageCopyResult {
    if term.mode().contains(TermMode::ALT_SCREEN) {
        return OlderPageCopyResult::AlternateScreen;
    }

    let grid = term.grid();
    let hist = grid.history_size();
    let grid_cols = grid.columns();
    let cols = grid_cols.min(CONVERSATION_MAX_CELLS_PER_LINE);

    if cols == 0 || grid_cols != params.expected_cols || params.max_logical_lines == 0 {
        return OlderPageCopyResult::NeedsSync { rows_read: 0 };
    }

    let budget = conversation_lock_row_budget(cols);
    let mut reader = GridRowReader::new(grid, hist, budget);

    let Some(live_total_hist_pushed) = resolve_live_hist_pushed(&mut reader, hist, cols, grid_cols, params) else {
        return OlderPageCopyResult::NeedsSync {
            rows_read: reader.rows_read(),
        };
    };

    let live_min_surviving_hrow = live_total_hist_pushed.saturating_sub(hist as u64);
    if params.target_end_hrow < live_min_surviving_hrow {
        return OlderPageCopyResult::NeedsSync {
            rows_read: reader.rows_read(),
        };
    }
    if params.target_end_hrow == live_min_surviving_hrow {
        return OlderPageCopyResult::AtGridTop {
            rows_read: reader.rows_read(),
        };
    }
    if params.target_end_hrow > live_total_hist_pushed {
        return OlderPageCopyResult::NeedsSync {
            rows_read: reader.rows_read(),
        };
    }

    let effective_floor_hrow = params
        .stop_at_hrow
        .map_or(live_min_surviving_hrow, |floor| floor.max(live_min_surviving_hrow));
    if params.target_end_hrow <= effective_floor_hrow {
        return OlderPageCopyResult::AtGridTop {
            rows_read: reader.rows_read(),
        };
    }

    let Ok(start_dist) = usize::try_from(live_total_hist_pushed - (params.target_end_hrow - 1)) else {
        return OlderPageCopyResult::NeedsSync {
            rows_read: reader.rows_read(),
        };
    };
    if start_dist == 0 || start_dist > hist {
        return OlderPageCopyResult::AtGridTop {
            rows_read: reader.rows_read(),
        };
    }

    let max_rows_avail = usize::try_from(params.target_end_hrow - effective_floor_hrow).unwrap_or(usize::MAX);
    copy_older_rows_loop(
        &mut reader,
        CopyLoopArgs {
            hist,
            cols,
            grid_cols,
            start_dist,
            max_rows_avail,
            max_logical_lines: params.max_logical_lines,
            target_end_hrow: params.target_end_hrow,
            live_min_surviving_hrow,
            live_total_hist_pushed,
        },
    )
}

fn resolve_live_hist_pushed(
    reader: &mut GridRowReader<'_>,
    hist: usize,
    cols: usize,
    grid_cols: usize,
    params: OlderPageCopyParams,
) -> Option<u64> {
    // The generation check precedes the grid lock. Verify the tracked row even when
    // history size is unchanged: at the scrollback limit, new rows evict old ones.
    if params.terminal_unchanged && hist == 0 && params.tracker_prev_hist == 0 {
        return Some(params.tracker_total_hist_pushed);
    }
    if hist < params.tracker_prev_hist {
        return None;
    }
    let (ptr_tok, prev_hash) = params.tracker_row_anchor?;
    let min_delta = hist.saturating_sub(params.tracker_prev_hist);
    let max_probe = (reader.remaining() / 4).max(1);
    let probe_start = 1usize.saturating_add(min_delta);
    let probe_end = probe_start.saturating_add(max_probe).min(hist);

    for dist in probe_start..=probe_end {
        let row = reader.read_history_row(dist)?;
        if row_ptr_token(row, cols) == ptr_tok && row_content_hash(row, cols, grid_cols) == prev_hash {
            let delta = dist.saturating_sub(1) as u64;
            return Some(params.tracker_total_hist_pushed.saturating_add(delta));
        }
    }
    None
}

#[derive(Clone, Copy)]
struct CopyLoopArgs {
    hist: usize,
    cols: usize,
    grid_cols: usize,
    start_dist: usize,
    max_rows_avail: usize,
    max_logical_lines: usize,
    target_end_hrow: u64,
    live_min_surviving_hrow: u64,
    live_total_hist_pushed: u64,
}

fn copy_older_rows_loop(reader: &mut GridRowReader<'_>, args: CopyLoopArgs) -> OlderPageCopyResult {
    let hint = args.max_logical_lines.min(args.max_rows_avail).min(reader.remaining());
    let mut rows_rev = FlatRowBuffer::with_capacity(hint, args.cols);
    let mut dist = args.start_dist;
    let mut copied = 0usize;
    let mut logical_lines = 0usize;
    let mut leading_partial = false;
    let mut checked_leading = false;

    while copied < args.max_rows_avail && dist <= args.hist {
        if reader.remaining() == 0 {
            break;
        }
        // Keep one row of budget to check whether the row above our copied
        // slice wraps into the oldest copied row.
        if reader.remaining() == 1 && dist < args.hist {
            if copied == 0 {
                return OlderPageCopyResult::NeedsSync {
                    rows_read: reader.rows_read(),
                };
            }
            if let Some(row) = reader.read_history_row(dist) {
                leading_partial = row_is_wrapped(row, args.grid_cols);
                checked_leading = true;
            }
            break;
        }

        let Some(row) = reader.read_history_row(dist) else {
            break;
        };
        let wrapped = row_is_wrapped(row, args.grid_cols);
        if copied == 0 {
            if wrapped {
                // `target_end_hrow` landed inside a wrapped logical line (for
                // example right after a row-growth pull before `update()`
                // settled); wait for the tail sync instead of truncating.
                return OlderPageCopyResult::NeedsSync {
                    rows_read: reader.rows_read(),
                };
            }
            logical_lines = 1;
        } else if !wrapped {
            if logical_lines >= args.max_logical_lines {
                // Row `dist` ends the preceding logical line without wrapping
                // into our slice, so we have `max_logical_lines` complete lines
                // with `leading_partial == false`.
                leading_partial = false;
                checked_leading = true;
                break;
            }
            logical_lines += 1;
        }

        let end = if wrapped {
            args.cols
        } else {
            trimmed_row_end(row, args.cols)
        };
        rows_rev.push_row(row, end, wrapped);
        copied += 1;
        dist += 1;
    }

    if copied == 0 {
        return OlderPageCopyResult::NeedsSync {
            rows_read: reader.rows_read(),
        };
    }

    let reached_grid_top = dist > args.hist;
    if !reached_grid_top && !checked_leading && reader.remaining() > 0 {
        leading_partial = reader
            .read_history_row(dist)
            .is_some_and(|row| row_is_wrapped(row, args.grid_cols));
    }

    OlderPageCopyResult::Copied(OlderPageRawCopy {
        replay_start: ReplayStart::Ordinary,
        clear_mark: None,
        rows_read: reader.rows_read(),
        start_hrow: args.target_end_hrow.saturating_sub(copied as u64),
        end_hrow: args.target_end_hrow,
        leading_partial,
        live_min_surviving_hrow: args.live_min_surviving_hrow,
        live_total_hist_pushed: args.live_total_hist_pushed,
        rows_rev,
    })
}
