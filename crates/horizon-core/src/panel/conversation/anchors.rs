//! Off-lock lazy logical-line hashing and bounded reflow anchor matching.

use std::sync::Arc;

use super::extract::{CONVERSATION_MAX_CELLS_PER_LINE, CONVERSATION_PARSE_WINDOW};
use super::scroll_tracker::CachedRow;

/// Number of consecutive logical lines folded into each reflow anchor hash.
pub(super) const ANCHOR_WINDOW_LINES: usize = 4;

/// Maximum logical-line offset checked in each direction around an anchor's
/// expected position during the column-resize fast path before falling back to
/// a bounded parse-window scan.
pub(super) const ANCHOR_FAST_RADIUS: usize = 32;

/// Maximum leading or trailing logical lines scanned when searching for a
/// non-empty anchor window.
pub(super) const ANCHOR_NONEMPTY_SCAN_LIMIT: usize = 64;

pub(super) const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
pub(super) const FNV_PRIME: u64 = 0x0100_0000_01b3;

#[derive(Clone, Copy, Debug)]
pub(super) struct LogicalAnchor {
    pub(super) line_no: u64,
    pub(super) dist_from_end: usize,
    pub(super) hash: u64,
    pub(super) len: usize,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct LogicalRange {
    pub(super) start_row: usize,
    pub(super) end_row: usize,
}

pub(super) struct LazyLineHashes<'a> {
    hist: &'a [Arc<CachedRow>],
    screen: &'a [CachedRow],
    ranges: &'a [LogicalRange],
    cache: Vec<Option<(u64, bool)>>,
}

impl<'a> LazyLineHashes<'a> {
    pub(super) fn new(hist: &'a [Arc<CachedRow>], screen: &'a [CachedRow], ranges: &'a [LogicalRange]) -> Self {
        Self {
            hist,
            screen,
            ranges,
            cache: vec![None; ranges.len()],
        }
    }

    fn row_at(&self, idx: usize) -> &'a CachedRow {
        if idx < self.hist.len() {
            &self.hist[idx]
        } else {
            &self.screen[idx - self.hist.len()]
        }
    }

    fn line_entry(&mut self, idx: usize) -> Option<(u64, bool)> {
        if idx >= self.ranges.len() {
            return None;
        }
        if let Some(entry) = self.cache[idx] {
            return Some(entry);
        }
        let range = self.ranges[idx];
        let mut hash = FNV_OFFSET;
        let mut cells = 0usize;
        let mut non_empty = false;

        for r in range.start_row..range.end_row {
            let row = self.row_at(r);
            if cells >= CONVERSATION_MAX_CELLS_PER_LINE {
                break;
            }
            for run in &row.runs {
                if cells >= CONVERSATION_MAX_CELLS_PER_LINE {
                    break;
                }
                let Some(piece) = row.text.get(run.start as usize..run.end as usize) else {
                    continue;
                };
                let avail = CONVERSATION_MAX_CELLS_PER_LINE - cells;
                let run_cells = usize::from(run.cells);
                if run_cells <= avail {
                    for ch in piece.chars() {
                        if ch != ' ' {
                            non_empty = true;
                        }
                        hash ^= u64::from(u32::from(ch));
                        hash = hash.wrapping_mul(FNV_PRIME);
                    }
                    cells += run_cells;
                } else {
                    let mut taken = 0usize;
                    for ch in piece.chars() {
                        if ch != ' ' {
                            non_empty = true;
                        }
                        hash ^= u64::from(u32::from(ch));
                        hash = hash.wrapping_mul(FNV_PRIME);
                        taken += 1;
                        if taken >= avail {
                            break;
                        }
                    }
                    cells = CONVERSATION_MAX_CELLS_PER_LINE;
                }
            }
        }
        hash ^= cells as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
        let entry = (hash, non_empty);
        self.cache[idx] = Some(entry);
        Some(entry)
    }

    pub(super) fn line_non_empty(&mut self, idx: usize) -> bool {
        self.line_entry(idx).is_some_and(|(_, non_empty)| non_empty)
    }

    pub(super) fn combine_window_hash(&mut self, start: usize, len: usize) -> Option<u64> {
        let end = start.checked_add(len)?;
        if end > self.ranges.len() {
            return None;
        }
        let mut hash = FNV_OFFSET ^ (len as u64);
        for idx in start..end {
            let (line_hash, _) = self.line_entry(idx)?;
            hash ^= line_hash;
            hash = hash.wrapping_mul(FNV_PRIME);
        }
        Some(hash)
    }

    pub(super) fn window_matches(&mut self, start: usize, anchor: LogicalAnchor) -> bool {
        self.combine_window_hash(start, anchor.len) == Some(anchor.hash)
    }
}

pub(super) fn build_window_anchor(
    cache: &mut LazyLineHashes<'_>,
    start: usize,
    total: usize,
    line_no: u64,
) -> Option<LogicalAnchor> {
    let avail = total.saturating_sub(start);
    let len = avail.min(ANCHOR_WINDOW_LINES);
    if len == 0 {
        return None;
    }
    let hash = cache.combine_window_hash(start, len)?;
    Some(LogicalAnchor {
        line_no,
        dist_from_end: total.saturating_sub(start),
        hash,
        len,
    })
}

pub(super) fn build_newest_anchor(
    cache: &mut LazyLineHashes<'_>,
    region_end: usize,
    total: usize,
    window_base_line: u64,
) -> Option<LogicalAnchor> {
    if region_end == 0 {
        return None;
    }
    let default_start = region_end.saturating_sub(ANCHOR_WINDOW_LINES);
    let scan_floor = region_end.saturating_sub(ANCHOR_NONEMPTY_SCAN_LIMIT);
    let mut chosen = default_start;
    for idx in (scan_floor..region_end).rev() {
        if cache.line_non_empty(idx) {
            chosen = idx.min(default_start);
            break;
        }
    }
    let len = region_end.saturating_sub(chosen).min(ANCHOR_WINDOW_LINES);
    if len == 0 {
        return None;
    }
    let hash = cache.combine_window_hash(chosen, len)?;
    Some(LogicalAnchor {
        line_no: window_base_line + chosen as u64,
        dist_from_end: total.saturating_sub(chosen),
        hash,
        len,
    })
}

/// Build a full-width non-empty history anchor. History regions shorter than
/// [`ANCHOR_WINDOW_LINES`] or containing only blank lines return `None` so
/// they cannot falsely match identical single lines on the live screen ahead
/// of the full-width `newest_window_anchor`.
pub(super) fn build_newest_hist_anchor(
    cache: &mut LazyLineHashes<'_>,
    hist_logical_end: usize,
    total: usize,
    window_base_line: u64,
) -> Option<LogicalAnchor> {
    if hist_logical_end < ANCHOR_WINDOW_LINES {
        return None;
    }
    let default_start = hist_logical_end - ANCHOR_WINDOW_LINES;
    let scan_floor = hist_logical_end.saturating_sub(ANCHOR_NONEMPTY_SCAN_LIMIT);
    let mut chosen = None;
    for idx in (scan_floor..hist_logical_end).rev() {
        if cache.line_non_empty(idx) {
            chosen = Some(idx.min(default_start));
            break;
        }
    }
    let chosen = chosen?;
    let hash = cache.combine_window_hash(chosen, ANCHOR_WINDOW_LINES)?;
    Some(LogicalAnchor {
        line_no: window_base_line + chosen as u64,
        dist_from_end: total.saturating_sub(chosen),
        hash,
        len: ANCHOR_WINDOW_LINES,
    })
}

pub(super) fn find_anchor_fast_from_end(
    cache: &mut LazyLineHashes<'_>,
    total: usize,
    anchor: LogicalAnchor,
) -> Option<usize> {
    if total < anchor.len {
        return None;
    }
    let max_start = total - anchor.len;
    let expected = total.saturating_sub(anchor.dist_from_end).min(max_start);
    if cache.window_matches(expected, anchor) {
        return Some(expected);
    }
    for offset in 1..=ANCHOR_FAST_RADIUS {
        if let Some(newer) = expected.checked_add(offset)
            && newer <= max_start
            && cache.window_matches(newer, anchor)
        {
            return Some(newer);
        }
        if let Some(older) = expected.checked_sub(offset)
            && cache.window_matches(older, anchor)
        {
            return Some(older);
        }
    }
    None
}

pub(super) fn find_anchor_in_window_newest_first(
    cache: &mut LazyLineHashes<'_>,
    total: usize,
    anchor: LogicalAnchor,
) -> Option<usize> {
    if total < anchor.len {
        return None;
    }
    let max_start = total - anchor.len;
    let expected = total.saturating_sub(anchor.dist_from_end).min(max_start);
    let mut best: Option<(usize, usize)> = None;
    for idx in (0..=max_start).rev() {
        if cache.window_matches(idx, anchor) {
            let dist = idx.abs_diff(expected);
            if best.is_none_or(|(_, best_dist)| dist < best_dist) {
                best = Some((idx, dist));
                if dist == 0 {
                    break;
                }
            }
        }
    }
    best.map(|(idx, _)| idx)
}

pub(super) fn build_logical_ranges(hist: &[Arc<CachedRow>], screen: &[CachedRow]) -> Vec<LogicalRange> {
    let total_rows = hist.len() + screen.len();
    if total_rows == 0 {
        return Vec::new();
    }
    let mut ranges = Vec::with_capacity(total_rows.min(CONVERSATION_PARSE_WINDOW));
    let mut start = 0usize;
    for idx in 0..total_rows {
        let wrapped = if idx < hist.len() {
            hist[idx].wrapped
        } else {
            screen[idx - hist.len()].wrapped
        };
        if !wrapped || idx + 1 == total_rows {
            ranges.push(LogicalRange {
                start_row: start,
                end_row: idx + 1,
            });
            start = idx + 1;
        }
    }
    ranges
}
