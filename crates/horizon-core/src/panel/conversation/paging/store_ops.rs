//! Resident older-page store mutations, scrollback-cap eviction, window
//! enforcement, and UI status snapshots for [`super::worker_state::PanelPagedState`].

use std::collections::VecDeque;

use horizon_conversation::reader::{TerminalLine, TerminalLines};
use horizon_conversation::{HistoryPage, LineRange, PagedDocument, parse_older_history_page, parse_tail_history_page};

use super::PagingStatusSnapshot;
use super::worker_state::{PanelPagedState, find_clear_divider_line};

#[derive(Clone, Debug)]
pub(super) struct StoredOlderPage {
    pub(super) page: HistoryPage,
    pub(super) lines: Vec<TerminalLine>,
    pub(super) line_start_hrows: Vec<u64>,
    pub(super) end_hrow: u64,
}

impl StoredOlderPage {
    pub(super) const fn range(&self) -> LineRange {
        self.page.range()
    }

    pub(super) fn start_hrow(&self) -> u64 {
        self.line_start_hrows.first().copied().unwrap_or(self.end_hrow)
    }

    fn slice_to_range(&mut self, target: LineRange) {
        let cur = self.page.range();
        if target.start_line > cur.start_line {
            let drop_left = usize::try_from(target.start_line - cur.start_line)
                .unwrap_or(self.lines.len())
                .min(self.lines.len());
            self.lines.drain(..drop_left);
            self.line_start_hrows.drain(..drop_left);
        }
        let target_len = usize::try_from(target.len()).unwrap_or(self.lines.len());
        if target_len < self.lines.len() {
            if let Some(&new_end) = self.line_start_hrows.get(target_len) {
                self.end_hrow = new_end;
            }
            self.lines.truncate(target_len);
            self.line_start_hrows.truncate(target_len);
        }
    }
}

impl PanelPagedState {
    pub(super) fn insert_stored_older_page(&mut self, stored: StoredOlderPage) -> bool {
        let clear_line = find_clear_divider_line(stored.page.document());
        if let Some(floor) = self.observed_clear_floor
            && stored.range().start_line <= floor
            && clear_line < Some(floor)
        {
            return false;
        }
        self.record_op("insert_older_page");
        if !self.paged_doc.insert_older_page(stored.page.clone()) {
            return false;
        }
        if let Some(line) = clear_line {
            self.observed_clear_floor = Some(self.observed_clear_floor.map_or(line, |cur| cur.max(line)));
        }

        let insert_idx = self
            .older_store
            .partition_point(|existing| existing.range().start_line < stored.range().start_line);
        self.older_store.insert(insert_idx, stored);
        sync_store_with_paged_doc(&mut self.older_store, &self.paged_doc);
        true
    }

    pub(super) fn pop_back_older_page(&mut self) {
        if self.older_store.pop_back().is_none() {
            return;
        }
        self.record_op("enforce_window");
        if self.older_store.is_empty() {
            let tail_range = self
                .paged_doc
                .tail()
                .map_or_else(LineRange::default, HistoryPage::range);
            let _ = self.paged_doc.enforce_window(tail_range, 0);
        } else {
            let keep = LineRange::new(
                self.older_store[0].range().start_line,
                self.older_store[self.older_store.len() - 1].range().end_line,
            );
            let _ = self.paged_doc.enforce_window(keep, self.older_store.len());
        }
    }

    pub(super) fn enforce_window_internal(&mut self, keep_range: LineRange, max_older_pages: usize) -> bool {
        if self.older_store.is_empty() {
            return false;
        }
        self.record_op("enforce_window");
        let released = self.paged_doc.enforce_window(keep_range, max_older_pages);
        if released.is_empty() {
            return false;
        }
        self.older_store.retain(|entry| !released.contains(&entry.range()));
        true
    }

    pub(super) fn evict_before_hrow(&mut self, min_surviving_hrow: u64) -> bool {
        let mut changed = false;

        while let Some(front) = self.older_store.front() {
            if front.end_hrow <= min_surviving_hrow {
                let evicted_end = front.range().end_line;
                self.older_store.pop_front();
                let _ = self.paged_doc.evict_before_line(evicted_end);
                changed = true;
            } else {
                break;
            }
        }

        if let Some(front) = self.older_store.front()
            && front.start_hrow() < min_surviving_hrow
        {
            let keep_idx = front
                .line_start_hrows
                .partition_point(|&hrow| hrow < min_surviving_hrow);
            if keep_idx >= front.lines.len() {
                let evicted_end = front.range().end_line;
                self.older_store.pop_front();
                let _ = self.paged_doc.evict_before_line(evicted_end);
                changed = true;
            } else if keep_idx > 0 {
                let new_start_line = front.range().start_line.saturating_add(keep_idx as u64);
                let end_line = front.range().end_line;
                let end_hrow = front.end_hrow;
                let surviving_lines = front.lines[keep_idx..].to_vec();
                let surviving_hrows = front.line_start_hrows[keep_idx..].to_vec();
                let sentinel = self.sentinel_line_after(0, end_line);
                let input = TerminalLines {
                    base_line: new_start_line,
                    lines: surviving_lines,
                };
                self.record_op("older_page_parse");
                let reparsed = parse_older_history_page(self.agent_kind, &input, sentinel.as_ref(), end_line);
                self.older_store[0] = StoredOlderPage {
                    page: reparsed,
                    lines: input.lines,
                    line_start_hrows: surviving_hrows,
                    end_hrow,
                };
                self.rebuild_paged_doc_from_store();
                changed = true;
            }
        }

        let mut prefix_trimmed = false;
        if !self.merged_tail_prefix.is_empty() {
            let keep_idx = self
                .merged_tail_prefix_hrows
                .partition_point(|&hrow| hrow < min_surviving_hrow);
            if keep_idx > 0 {
                let drop_n = keep_idx.min(self.merged_tail_prefix.len());
                self.merged_tail_prefix.drain(..drop_n);
                self.merged_tail_prefix_hrows.drain(..drop_n);
                self.merged_tail_prefix_base = self.merged_tail_prefix_base.saturating_add(drop_n as u64);
                prefix_trimmed = true;
                changed = true;
            }
        }

        if changed && (prefix_trimmed || (self.older_store.is_empty() && self.merged_tail_prefix.is_empty())) {
            self.seed_tail_page();
        }

        changed
    }

    pub(super) fn replace_paged_tail(&mut self, new_tail_page: HistoryPage) {
        let end_shrank = self
            .paged_doc
            .tail()
            .is_some_and(|prev| new_tail_page.range().end_line < prev.range().end_line);
        if end_shrank && !self.older_store.is_empty() {
            // Live screen footer/spinner shrank at the bottom while all loaded
            // older pages remain strictly before `new_tail_page.range().end_line`.
            // Rebuild `paged_doc` from the cached older pages and `new_tail_page`
            // so `PagedDocument::replace_tail`'s shrink guard does not wipe valid
            // older pages.
            self.rebuild_paged_doc_with_tail(new_tail_page);
        } else {
            let _ = self.paged_doc.replace_tail(new_tail_page);
        }
    }

    pub(super) fn rebuild_paged_doc_from_store(&mut self) {
        let tail_page = self
            .paged_doc
            .tail()
            .cloned()
            .unwrap_or_else(|| parse_tail_history_page(self.agent_kind, &self.effective_tail_lines()));
        self.rebuild_paged_doc_with_tail(tail_page);
    }

    pub(super) fn rebuild_paged_doc_with_tail(&mut self, tail_page: HistoryPage) {
        let mut rebuilt = PagedDocument::from_tail(tail_page);
        for entry in self.older_store.iter().rev() {
            self.record_op("insert_older_page");
            let _ = rebuilt.insert_older_page(entry.page.clone());
        }
        sync_store_with_paged_doc(&mut self.older_store, &rebuilt);
        self.paged_doc = rebuilt;
    }

    pub(super) fn status_snapshot(&self) -> PagingStatusSnapshot {
        let mut loaded_ranges = Vec::with_capacity(self.older_store.len() + 1);
        let mut loaded_start_hrows = Vec::with_capacity(self.older_store.len() + 1);
        let mut older_end_hrows = Vec::with_capacity(self.older_store.len());

        for entry in &self.older_store {
            loaded_ranges.push(entry.range());
            loaded_start_hrows.push(entry.start_hrow());
            older_end_hrows.push(entry.end_hrow);
        }

        let live_end_line = self
            .raw_tail_lines
            .base_line
            .saturating_add(self.raw_tail_lines.lines.len() as u64);
        let tail_start = self
            .paged_doc
            .tail()
            .filter(|_| !self.older_store.is_empty() || !self.merged_tail_prefix.is_empty())
            .map_or_else(|| self.effective_tail_start_line(), |t| t.range().start_line);
        let tail_start_hrow = self.hrow_for_tail_line(tail_start);

        if self.last_tail_doc.is_some() {
            loaded_ranges.push(LineRange::new(tail_start, live_end_line));
            loaded_start_hrows.push(tail_start_hrow);
        }

        let oldest_loaded_line = loaded_ranges.first().map(|r| r.start_line);
        let oldest_loaded_hrow = loaded_start_hrows.first().copied();

        PagingStatusSnapshot {
            loaded_ranges,
            loaded_start_hrows,
            older_end_hrows,
            older_page_count: self.older_store.len(),
            has_merged_tail_prefix: !self.merged_tail_prefix.is_empty(),
            oldest_loaded_line,
            oldest_loaded_hrow,
            live_end_line,
            min_surviving_hrow: self.min_surviving_hrow,
            clear_floor_line: self.observed_clear_floor,
            reached_grid_top: self.reached_grid_top,
        }
    }

    fn hrow_for_tail_line(&self, line: u64) -> u64 {
        if !self.merged_tail_prefix_hrows.is_empty()
            && line >= self.merged_tail_prefix_base
            && let Ok(off) = usize::try_from(line - self.merged_tail_prefix_base)
            && let Some(&h) = self.merged_tail_prefix_hrows.get(off)
        {
            return h;
        }
        if line >= self.raw_tail_lines.base_line
            && let Ok(off) = usize::try_from(line - self.raw_tail_lines.base_line)
            && let Some(Some(h)) = self.raw_tail_hrows.get(off)
        {
            return *h;
        }
        self.effective_tail_start_hrow()
    }
}

fn sync_store_with_paged_doc(older_store: &mut VecDeque<StoredOlderPage>, paged_doc: &PagedDocument) {
    let mut synced = VecDeque::with_capacity(paged_doc.older_pages().len());
    for page in paged_doc.older_pages() {
        let range = page.range();
        if let Some(pos) = older_store
            .iter()
            .position(|entry| entry.range().start_line <= range.start_line && entry.range().end_line >= range.end_line)
            && let Some(mut entry) = older_store.remove(pos)
        {
            entry.slice_to_range(range);
            entry.page = page.clone();
            synced.push_back(entry);
        }
    }
    *older_store = synced;
}
