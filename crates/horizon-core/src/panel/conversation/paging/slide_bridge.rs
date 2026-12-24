//! Sliding-tail bridging (fixing B3), tail-seam reconciliation, and merged
//! tail-prefix promotion for [`super::worker_state::PanelPagedState`].

use horizon_conversation::reader::{ReaderLimits, TerminalLine, TerminalLines};
use horizon_conversation::{
    CONVERSATION_HISTORY_PAGE_LINES, HistoryPage, MAX_HISTORY_PAGE_LINES, check_page_join, parse_older_history_page,
    parse_tail_history_page,
};

use super::seam_join::{IncomingOlderSlice, block_join_line, build_extended_slice, candidate_person_lines};
use super::worker_state::{PanelPagedState, StoredOlderPage, find_clear_divider_line};

enum BridgeChoice {
    CoalesceWithLast(StoredOlderPage),
    AppendNewPage(StoredOlderPage),
    MergeIntoTail { include_last_older: bool },
    Chunked(Vec<TerminalLine>, Vec<u64>, Option<TerminalLine>, u64),
}

struct BridgeSelectionArgs<'a> {
    last_older: &'a StoredOlderPage,
    new_tail_page: &'a HistoryPage,
    slid_lines: &'a [TerminalLine],
    slid_hrows: &'a [u64],
    eff_tail: &'a TerminalLines,
    eff_hrows: &'a [Option<u64>],
    candidates: &'a [u64],
}

impl PanelPagedState {
    pub(super) fn advance_merged_tail_prefix(
        &mut self,
        prev_raw_tail: &TerminalLines,
        prev_raw_hrows: &[Option<u64>],
    ) -> bool {
        let prev_base = prev_raw_tail.base_line;
        let prev_end = prev_base.saturating_add(prev_raw_tail.lines.len() as u64);
        let new_base = self.raw_tail_lines.base_line;
        if new_base > prev_end {
            return true;
        }
        if new_base < prev_base {
            // A row-only resize grew the visible screen backward into lines
            // already held in `merged_tail_prefix`; trim the overlapping suffix
            // without dropping any loaded older pages.
            let keep = usize::try_from(new_base.saturating_sub(self.merged_tail_prefix_base))
                .unwrap_or(0)
                .min(self.merged_tail_prefix.len());
            self.merged_tail_prefix.truncate(keep);
            self.merged_tail_prefix_hrows.truncate(keep);
            if self.merged_tail_prefix.is_empty() {
                self.merged_tail_prefix_base = new_base;
            }
            return false;
        }
        if new_base > prev_base {
            let slide = usize::try_from(new_base - prev_base)
                .unwrap_or(0)
                .min(prev_raw_tail.lines.len());
            let fallback_hrow = self
                .merged_tail_prefix_hrows
                .last()
                .copied()
                .unwrap_or(self.raw_tail_hist_start_hrow);
            for (i, line) in prev_raw_tail.lines.iter().enumerate().take(slide) {
                self.merged_tail_prefix.push(line.clone());
                self.merged_tail_prefix_hrows
                    .push(prev_raw_hrows.get(i).copied().flatten().unwrap_or(fallback_hrow));
            }
        }
        if self.merged_tail_prefix.len() + self.raw_tail_lines.lines.len() > ReaderLimits::MAX_PARSED_LINES {
            self.promote_merged_tail_prefix();
        }
        false
    }

    pub(super) fn promote_merged_tail_prefix(&mut self) {
        if self.merged_tail_prefix.is_empty() {
            return;
        }
        let prefix_lines = std::mem::take(&mut self.merged_tail_prefix);
        let prefix_hrows = std::mem::take(&mut self.merged_tail_prefix_hrows);
        let prefix_base = self.merged_tail_prefix_base;
        self.merged_tail_prefix_base = self.raw_tail_lines.base_line;

        self.record_op("tail_parse");
        let raw_tail_page = parse_tail_history_page(self.agent_kind, &self.raw_tail_lines);
        self.replace_paged_tail(raw_tail_page);

        let mut offset = 0usize;
        while offset < prefix_lines.len() {
            let remaining = prefix_lines.len() - offset;
            if remaining <= MAX_HISTORY_PAGE_LINES {
                let start_line = prefix_base.saturating_add(offset as u64);
                let _ = self.join_slice_before_right(IncomingOlderSlice {
                    right_idx: self.older_store.len(),
                    new_start: start_line,
                    target_end_line: self.raw_tail_lines.base_line,
                    new_lines: prefix_lines[offset..].to_vec(),
                    new_hrows: prefix_hrows[offset..].to_vec(),
                    end_hrow: self.raw_tail_hist_start_hrow,
                });
                break;
            }
            let chunk_base = prefix_base.saturating_add(offset as u64);
            let chunk_end = offset + self.whole_block_rows(chunk_base, &prefix_lines[offset..]);
            let join_line = prefix_base.saturating_add(chunk_end as u64);
            let sentinel = prefix_lines.get(chunk_end);
            let end_hrow = prefix_hrows
                .get(chunk_end)
                .copied()
                .unwrap_or(self.raw_tail_hist_start_hrow);
            let slice = TerminalLines {
                base_line: chunk_base,
                lines: prefix_lines[offset..chunk_end].to_vec(),
            };
            self.record_op("older_page_parse");
            let page = parse_older_history_page(self.agent_kind, &slice, sentinel, join_line);
            let _ = self.insert_stored_older_page(StoredOlderPage {
                page,
                lines: slice.lines,
                line_start_hrows: prefix_hrows[offset..chunk_end].to_vec(),
                end_hrow,
            });
            offset = chunk_end;
        }

        if self.older_store.len() > self.max_older_pages {
            let keep = self
                .last_keep_range
                .or_else(|| self.older_store.front().map(StoredOlderPage::range))
                .unwrap_or_else(|| {
                    self.paged_doc
                        .tail()
                        .map_or_else(horizon_conversation::LineRange::default, HistoryPage::range)
                });
            let _ = self.enforce_window_internal(keep, self.max_older_pages);
        }
    }

    pub(super) fn reconcile_tail_seam(&mut self, new_tail_page: HistoryPage) {
        let Some(last) = self.older_store.back().cloned() else {
            self.replace_paged_tail(new_tail_page);
            return;
        };
        let eff_tail = self.effective_tail_lines();
        let eff_tail_start = eff_tail.base_line;
        let tail_hrows = self.effective_tail_hrows();
        let last_start = last.range().start_line;
        let last_end = last.range().end_line;

        for join_line in candidate_person_lines(&new_tail_page, last_end, last_start) {
            let tail_take = usize::try_from(join_line.saturating_sub(eff_tail_start)).unwrap_or(0);
            let overlap_start = usize::try_from(last_end.saturating_sub(eff_tail_start)).unwrap_or(0);
            if tail_take > eff_tail.lines.len() || overlap_start > tail_take {
                continue;
            }
            let mut combined = last.lines.clone();
            combined.extend(eff_tail.lines[overlap_start..tail_take].iter().cloned());
            let mut combined_hrows = last.line_start_hrows.clone();
            for h in &tail_hrows[overlap_start..tail_take] {
                combined_hrows.push(h.unwrap_or(last.end_hrow));
            }
            let end_hrow = tail_hrows
                .get(tail_take)
                .copied()
                .flatten()
                .unwrap_or(self.raw_tail_hist_start_hrow);
            let sentinel = eff_tail.lines.get(tail_take);
            let input = TerminalLines {
                base_line: last_start,
                lines: combined,
            };
            self.record_op("older_page_parse");
            let rebuilt = parse_older_history_page(self.agent_kind, &input, sentinel, join_line);
            self.record_op("check_page_join");
            let right_ok = check_page_join(&rebuilt, &new_tail_page, join_line).is_ok();
            let left_ok = self.older_store.len() < 2
                || self.older_store.get(self.older_store.len() - 2).is_none_or(|left| {
                    left.range().end_line < last_start || check_page_join(&left.page, &rebuilt, last_start).is_ok()
                });
            if right_ok && left_ok {
                self.pop_back_older_page();
                self.replace_paged_tail(new_tail_page);
                let _ = self.insert_stored_older_page(StoredOlderPage {
                    page: rebuilt,
                    lines: input.lines,
                    line_start_hrows: combined_hrows,
                    end_hrow,
                });
                return;
            }
        }

        if last.lines.len() + eff_tail.lines.len() <= ReaderLimits::MAX_PARSED_LINES {
            self.pop_back_older_page();
            let mut prefix_lines = last.lines;
            let mut prefix_hrows = last.line_start_hrows;
            if self.raw_tail_lines.base_line < last_end {
                let keep = usize::try_from(self.raw_tail_lines.base_line.saturating_sub(last_start)).unwrap_or(0);
                prefix_lines.truncate(keep);
                prefix_hrows.truncate(keep);
            }
            if !self.merged_tail_prefix.is_empty() {
                prefix_lines.append(&mut self.merged_tail_prefix);
                prefix_hrows.append(&mut self.merged_tail_prefix_hrows);
            }
            self.merged_tail_prefix = prefix_lines;
            self.merged_tail_prefix_hrows = prefix_hrows;
            self.merged_tail_prefix_base = last_start;
            self.record_op("tail_parse");
            let merged_tail = parse_tail_history_page(self.agent_kind, &self.effective_tail_lines());
            self.replace_paged_tail(merged_tail);
            return;
        }

        self.replace_paged_tail(new_tail_page);
    }

    /// Bridge lines that slid off the top of the live tail window into
    /// `older_store` so streaming while older pages are loaded never opens a
    /// gap or doubles a turn (fault B3).
    pub(super) fn bridge_slid_tail_lines(
        &mut self,
        prev_raw_tail: &TerminalLines,
        prev_raw_hrows: &[Option<u64>],
        new_tail_page: HistoryPage,
    ) -> (bool, bool) {
        let Some(last_older) = self.older_store.back().cloned() else {
            self.replace_paged_tail(new_tail_page);
            return (false, false);
        };
        let last_older_end = last_older.range().end_line;
        let new_tail_start = self.effective_tail_start_line();
        let prev_base = prev_raw_tail.base_line;

        let mut slid_lines = Vec::new();
        let mut slid_hrows = Vec::new();
        if last_older_end >= prev_base && new_tail_start > last_older_end {
            let p_start = usize::try_from(last_older_end - prev_base).unwrap_or(prev_raw_tail.lines.len());
            let p_end = usize::try_from(new_tail_start - prev_base)
                .unwrap_or(prev_raw_tail.lines.len())
                .min(prev_raw_tail.lines.len());
            let p_start = p_start.min(p_end);
            for (i, line) in prev_raw_tail.lines.iter().enumerate().take(p_end).skip(p_start) {
                slid_lines.push(line.clone());
                slid_hrows.push(prev_raw_hrows.get(i).copied().flatten().unwrap_or(last_older.end_hrow));
            }
        }

        if slid_lines.is_empty() {
            self.replace_paged_tail(new_tail_page);
            return (false, false);
        }

        let eff_tail = self.effective_tail_lines();
        let eff_hrows = self.effective_tail_hrows();
        let candidates = candidate_person_lines(&new_tail_page, new_tail_start, last_older_end);

        let chosen = self.select_bridge_slice(&BridgeSelectionArgs {
            last_older: &last_older,
            new_tail_page: &new_tail_page,
            slid_lines: &slid_lines,
            slid_hrows: &slid_hrows,
            eff_tail: &eff_tail,
            eff_hrows: &eff_hrows,
            candidates: &candidates,
        });

        let mut saw_clear = false;
        match chosen {
            BridgeChoice::CoalesceWithLast(stored) => {
                self.replace_paged_tail(new_tail_page.clone());
                saw_clear = stored.page.has_clear_divider();
                self.pop_back_older_page();
                let _ = self.insert_stored_older_page(stored);
            }
            BridgeChoice::AppendNewPage(stored) => {
                self.replace_paged_tail(new_tail_page.clone());
                saw_clear = stored.page.has_clear_divider();
                let _ = self.insert_stored_older_page(stored);
            }
            BridgeChoice::MergeIntoTail { include_last_older } => {
                let mut prefix_lines = Vec::new();
                let mut prefix_hrows = Vec::new();
                let prefix_base = if include_last_older {
                    let start = last_older.range().start_line;
                    self.pop_back_older_page();
                    prefix_lines.extend(last_older.lines);
                    prefix_hrows.extend(last_older.line_start_hrows);
                    start
                } else {
                    last_older_end
                };
                prefix_lines.extend(slid_lines);
                prefix_hrows.extend(slid_hrows);
                if !self.merged_tail_prefix.is_empty() {
                    prefix_lines.append(&mut self.merged_tail_prefix);
                    prefix_hrows.append(&mut self.merged_tail_prefix_hrows);
                }
                self.merged_tail_prefix = prefix_lines;
                self.merged_tail_prefix_hrows = prefix_hrows;
                self.merged_tail_prefix_base = prefix_base;
                self.record_op("tail_parse");
                let merged_tail = parse_tail_history_page(self.agent_kind, &self.effective_tail_lines());
                let merged_clear = find_clear_divider_line(merged_tail.document());
                if merged_clear.is_some_and(|line| self.observed_clear_floor.is_none_or(|floor| line > floor)) {
                    saw_clear = true;
                    self.older_store.clear();
                    self.observed_clear_floor = merged_clear;
                }
                self.replace_paged_tail(merged_tail);
            }
            BridgeChoice::Chunked(lines, hrows, sentinel, end_hrow) => {
                self.replace_paged_tail(new_tail_page.clone());
                saw_clear = self.insert_bridge_chunks(last_older_end, &lines, &hrows, sentinel.as_ref(), end_hrow);
            }
        }

        let mut released_any = false;
        if self.older_store.len() > self.max_older_pages {
            let keep = self
                .last_keep_range
                .or_else(|| self.older_store.front().map(StoredOlderPage::range))
                .unwrap_or_else(|| new_tail_page.range());
            released_any = self.enforce_window_internal(keep, self.max_older_pages);
        }
        (released_any, saw_clear)
    }

    fn insert_bridge_chunks(
        &mut self,
        start_line: u64,
        lines: &[TerminalLine],
        hrows: &[u64],
        sentinel: Option<&TerminalLine>,
        end_hrow: u64,
    ) -> bool {
        let mut saw_clear = false;
        let mut offset = 0usize;
        while offset < lines.len() {
            let chunk_base = start_line.saturating_add(offset as u64);
            let chunk_end = offset + self.whole_block_rows(chunk_base, &lines[offset..]);
            let chunk_join = start_line.saturating_add(chunk_end as u64);
            let chunk_sentinel = if chunk_end < lines.len() {
                lines.get(chunk_end)
            } else {
                sentinel
            };
            let chunk_end_hrow = if chunk_end < hrows.len() {
                hrows[chunk_end]
            } else {
                end_hrow
            };
            let chunk_input = TerminalLines {
                base_line: chunk_base,
                lines: lines[offset..chunk_end].to_vec(),
            };
            self.record_op("older_page_parse");
            let chunk_page = parse_older_history_page(self.agent_kind, &chunk_input, chunk_sentinel, chunk_join);
            if chunk_page.has_clear_divider() {
                saw_clear = true;
            }
            let _ = self.insert_stored_older_page(StoredOlderPage {
                page: chunk_page,
                lines: chunk_input.lines,
                line_start_hrows: hrows[offset..chunk_end].to_vec(),
                end_hrow: chunk_end_hrow,
            });
            offset = chunk_end;
        }
        saw_clear
    }

    fn select_bridge_slice(&self, args: &BridgeSelectionArgs<'_>) -> BridgeChoice {
        let last_older_end = args.last_older.range().end_line;
        let new_tail_start = args.eff_tail.base_line;
        let fallback_hrow = self.raw_tail_hist_start_hrow;

        if args.slid_lines.len() > MAX_HISTORY_PAGE_LINES {
            return self.chunked_bridge(args);
        }

        let prev_older = self
            .older_store
            .len()
            .checked_sub(2)
            .and_then(|idx| self.older_store.get(idx));
        let join_list: Vec<u64> = if args.candidates.is_empty() {
            vec![block_join_line(args.new_tail_page, new_tail_start, last_older_end)]
        } else {
            args.candidates.to_vec()
        };
        let mut clear_fallback: Option<BridgeChoice> = None;
        let mut first_choice: Option<BridgeChoice> = None;
        let mut saw_left_mismatch = false;

        for join_line in join_list {
            let take_tail = usize::try_from(join_line.saturating_sub(new_tail_start))
                .unwrap_or(0)
                .min(args.eff_tail.lines.len());
            if args.slid_lines.len() + take_tail > MAX_HISTORY_PAGE_LINES {
                continue;
            }
            let (bridge_lines, bridge_hrows, bridge_end_hrow) = build_extended_slice(
                args.slid_lines,
                args.slid_hrows,
                fallback_hrow,
                &args.eff_tail.lines,
                args.eff_hrows,
                take_tail,
            );
            let sentinel = args.eff_tail.lines.get(take_tail);
            let eval = if args.last_older.lines.len() + bridge_lines.len() <= CONVERSATION_HISTORY_PAGE_LINES {
                self.eval_coalesce_bridge(
                    args,
                    prev_older,
                    bridge_lines,
                    bridge_hrows,
                    bridge_end_hrow,
                    sentinel,
                    join_line,
                )
            } else {
                self.eval_append_bridge(
                    args,
                    prev_older,
                    last_older_end,
                    bridge_lines,
                    bridge_hrows,
                    bridge_end_hrow,
                    sentinel,
                    join_line,
                    &mut saw_left_mismatch,
                )
            };
            match eval {
                CandidateEval::Safe(choice) => return choice,
                CandidateEval::ClearFallback(choice) if clear_fallback.is_none() => clear_fallback = Some(choice),
                CandidateEval::Unsafe(choice) if first_choice.is_none() => first_choice = Some(choice),
                CandidateEval::ClearFallback(_) | CandidateEval::Unsafe(_) => {}
            }
        }

        if args.slid_lines.len() + args.eff_tail.lines.len() <= ReaderLimits::MAX_PARSED_LINES {
            let include_last_older = (saw_left_mismatch || args.last_older.page.has_clear_divider())
                && args.last_older.lines.len() + args.slid_lines.len() + args.eff_tail.lines.len()
                    <= ReaderLimits::MAX_PARSED_LINES;
            return BridgeChoice::MergeIntoTail { include_last_older };
        }

        clear_fallback
            .or(first_choice)
            .unwrap_or_else(|| self.chunked_bridge(args))
    }

    fn chunked_bridge(&self, args: &BridgeSelectionArgs<'_>) -> BridgeChoice {
        let new_tail_start = args.eff_tail.base_line;
        let join_line = block_join_line(args.new_tail_page, new_tail_start, new_tail_start);
        let take_tail = usize::try_from(join_line - new_tail_start)
            .unwrap_or(0)
            .min(args.eff_tail.lines.len());
        let (lines, hrows, end_hrow) = build_extended_slice(
            args.slid_lines,
            args.slid_hrows,
            self.effective_tail_start_hrow(),
            &args.eff_tail.lines,
            args.eff_hrows,
            take_tail,
        );
        BridgeChoice::Chunked(lines, hrows, args.eff_tail.lines.get(take_tail).cloned(), end_hrow)
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_coalesce_bridge(
        &self,
        args: &BridgeSelectionArgs<'_>,
        prev_older: Option<&StoredOlderPage>,
        bridge_lines: Vec<TerminalLine>,
        bridge_hrows: Vec<u64>,
        bridge_end_hrow: u64,
        sentinel: Option<&TerminalLine>,
        join_line: u64,
    ) -> CandidateEval {
        let last_older_start = args.last_older.range().start_line;
        let mut combined = args.last_older.lines.clone();
        combined.extend(bridge_lines);
        let mut combined_hrows = args.last_older.line_start_hrows.clone();
        combined_hrows.extend(bridge_hrows);
        let input = TerminalLines {
            base_line: last_older_start,
            lines: combined,
        };
        self.record_op("older_page_parse");
        let merged_page = parse_older_history_page(self.agent_kind, &input, sentinel, join_line);
        self.record_op("check_page_join");
        let right_ok = check_page_join(&merged_page, args.new_tail_page, join_line).is_ok();
        let left_ok = prev_older.is_none_or(|prev| {
            prev.range().end_line < last_older_start
                || check_page_join(&prev.page, &merged_page, last_older_start).is_ok()
        });
        let is_clear_ok = merged_page.has_clear_divider() && merged_page.sentinel_matched_person();
        let choice = BridgeChoice::CoalesceWithLast(StoredOlderPage {
            page: merged_page,
            lines: input.lines,
            line_start_hrows: combined_hrows,
            end_hrow: bridge_end_hrow,
        });
        if right_ok && left_ok {
            CandidateEval::Safe(choice)
        } else if is_clear_ok {
            CandidateEval::ClearFallback(choice)
        } else {
            CandidateEval::Unsafe(choice)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_append_bridge(
        &self,
        args: &BridgeSelectionArgs<'_>,
        prev_older: Option<&StoredOlderPage>,
        last_older_end: u64,
        bridge_lines: Vec<TerminalLine>,
        bridge_hrows: Vec<u64>,
        bridge_end_hrow: u64,
        sentinel: Option<&TerminalLine>,
        join_line: u64,
        saw_left_mismatch: &mut bool,
    ) -> CandidateEval {
        let input = TerminalLines {
            base_line: last_older_end,
            lines: bridge_lines,
        };
        self.record_op("older_page_parse");
        let bridge_page = parse_older_history_page(self.agent_kind, &input, sentinel, join_line);
        self.record_op("check_page_join");
        let left_ok = check_page_join(&args.last_older.page, &bridge_page, last_older_end).is_ok();
        let right_ok = check_page_join(&bridge_page, args.new_tail_page, join_line).is_ok();
        let is_clear_ok = bridge_page.has_clear_divider() && bridge_page.sentinel_matched_person();

        if left_ok && right_ok {
            return CandidateEval::Safe(BridgeChoice::AppendNewPage(StoredOlderPage {
                page: bridge_page,
                lines: input.lines,
                line_start_hrows: bridge_hrows,
                end_hrow: bridge_end_hrow,
            }));
        }
        if !left_ok {
            *saw_left_mismatch = true;
            if args.last_older.lines.len() + input.lines.len() <= MAX_HISTORY_PAGE_LINES {
                return self.eval_coalesce_bridge(
                    args,
                    prev_older,
                    input.lines,
                    bridge_hrows,
                    bridge_end_hrow,
                    sentinel,
                    join_line,
                );
            }
        }
        let choice = BridgeChoice::AppendNewPage(StoredOlderPage {
            page: bridge_page,
            lines: input.lines,
            line_start_hrows: bridge_hrows,
            end_hrow: bridge_end_hrow,
        });
        if is_clear_ok {
            CandidateEval::ClearFallback(choice)
        } else {
            CandidateEval::Unsafe(choice)
        }
    }
}

enum CandidateEval {
    Safe(BridgeChoice),
    ClearFallback(BridgeChoice),
    Unsafe(BridgeChoice),
}
