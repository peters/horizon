//! Incoming older-page seam verification (`check_page_join`) and bounded
//! cross-edge merging for [`super::worker_state::PanelPagedState`].

use horizon_conversation::reader::{ReaderLimits, TerminalLine, TerminalLines};
use horizon_conversation::{
    BlockBody, HistoryPage, MAX_HISTORY_PAGE_LINES, check_page_join, parse_older_history_page, parse_tail_history_page,
};

use super::HistoryGenerationChangeReason;
use super::worker_state::{PanelPagedState, StoredOlderPage, find_clear_divider_line};

const MAX_JOIN_CANDIDATES: usize = 8;

pub(super) struct JoinResult {
    pub(super) changed: bool,
    pub(super) reason: Option<HistoryGenerationChangeReason>,
}

impl JoinResult {
    pub(super) const fn unchanged() -> Self {
        Self {
            changed: false,
            reason: None,
        }
    }

    pub(super) const fn loaded(changed: bool) -> Self {
        Self {
            changed,
            reason: if changed {
                Some(HistoryGenerationChangeReason::PageLoaded)
            } else {
                None
            },
        }
    }
}

pub(super) struct IncomingOlderSlice {
    pub(super) right_idx: usize,
    pub(super) new_start: u64,
    pub(super) target_end_line: u64,
    pub(super) new_lines: Vec<TerminalLine>,
    pub(super) new_hrows: Vec<u64>,
    pub(super) end_hrow: u64,
}

struct MergeSeamArgs {
    right_idx: usize,
    right_is_tail: bool,
    new_start: u64,
    new_lines: Vec<TerminalLine>,
    new_hrows: Vec<u64>,
    end_hrow: u64,
    right_lines: Vec<TerminalLine>,
    right_hrows: Vec<Option<u64>>,
}

enum CandidateSearch {
    Joined(JoinResult),
    NoSafeJoin {
        clear_candidate: Option<Box<StoredOlderPage>>,
    },
}

impl PanelPagedState {
    pub(super) fn join_slice_before_right(&mut self, slice: IncomingOlderSlice) -> JoinResult {
        let IncomingOlderSlice {
            right_idx,
            new_start,
            target_end_line,
            new_lines,
            new_hrows,
            end_hrow,
        } = slice;

        let right_is_tail = right_idx >= self.older_store.len();
        let Some((right_page, right_lines, right_hrows)) =
            self.load_right_neighbor_slice(right_idx, right_is_tail, target_end_line)
        else {
            return JoinResult::unchanged();
        };

        let candidates = candidate_person_lines(&right_page, target_end_line, new_start);
        let clear_candidate = match self.try_join_candidates(
            right_idx,
            new_start,
            target_end_line,
            &new_lines,
            &new_hrows,
            end_hrow,
            &right_page,
            &right_lines,
            &right_hrows,
            &candidates,
        ) {
            CandidateSearch::Joined(res) => return res,
            CandidateSearch::NoSafeJoin { clear_candidate } => clear_candidate,
        };

        let limit = if right_is_tail {
            ReaderLimits::MAX_PARSED_LINES
        } else {
            MAX_HISTORY_PAGE_LINES
        };
        if new_lines.len() + right_lines.len() <= limit {
            return self.merge_across_unsafe_seam(MergeSeamArgs {
                right_idx,
                right_is_tail,
                new_start,
                new_lines,
                new_hrows,
                end_hrow,
                right_lines,
                right_hrows,
            });
        }

        if let Some(cleared) = clear_candidate {
            return self.insert_clear_candidate(*cleared);
        }

        let fallback_join = candidates.first().copied().unwrap_or(target_end_line);
        self.insert_fallback_older_slice(
            new_start,
            target_end_line,
            fallback_join,
            &new_lines,
            &new_hrows,
            end_hrow,
            &right_lines,
            &right_hrows,
        )
    }

    fn load_right_neighbor_slice(
        &self,
        right_idx: usize,
        right_is_tail: bool,
        target_end_line: u64,
    ) -> Option<(HistoryPage, Vec<TerminalLine>, Vec<Option<u64>>)> {
        if right_is_tail {
            let tail_page = self.paged_doc.tail().cloned()?;
            let eff_tail = self.effective_tail_lines();
            let mut lines = eff_tail.lines;
            let mut hrows = self.effective_tail_hrows();
            if target_end_line > eff_tail.base_line {
                let off = usize::try_from(target_end_line - eff_tail.base_line)
                    .unwrap_or(lines.len())
                    .min(lines.len());
                lines.drain(..off);
                let h_off = off.min(hrows.len());
                hrows.drain(..h_off);
            }
            Some((tail_page, lines, hrows))
        } else {
            let stored = &self.older_store[right_idx];
            Some((
                stored.page.clone(),
                stored.lines.clone(),
                stored.line_start_hrows.iter().copied().map(Some).collect(),
            ))
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn try_join_candidates(
        &mut self,
        right_idx: usize,
        new_start: u64,
        target_end_line: u64,
        new_lines: &[TerminalLine],
        new_hrows: &[u64],
        end_hrow: u64,
        right_page: &HistoryPage,
        right_lines: &[TerminalLine],
        right_hrows: &[Option<u64>],
        candidates: &[u64],
    ) -> CandidateSearch {
        let mut clear_candidate: Option<Box<StoredOlderPage>> = None;

        for &join_line in candidates {
            let take_right = usize::try_from(join_line.saturating_sub(target_end_line)).unwrap_or(0);
            if take_right > right_lines.len() {
                continue;
            }
            let (slice_lines, slice_hrows, join_end_hrow) =
                build_extended_slice(new_lines, new_hrows, end_hrow, right_lines, right_hrows, take_right);
            let sentinel = right_lines.get(take_right);
            let input = TerminalLines {
                base_line: new_start,
                lines: slice_lines,
            };
            self.record_op("older_page_parse");
            let parsed = parse_older_history_page(self.agent_kind, &input, sentinel, join_line);

            self.record_op("check_page_join");
            let right_ok = check_page_join(&parsed, right_page, join_line).is_ok();
            let left_ok = right_idx == 0
                || self.older_store.get(right_idx - 1).is_none_or(|left| {
                    left.range().end_line < new_start || check_page_join(&left.page, &parsed, new_start).is_ok()
                });

            if right_ok && left_ok {
                let inserted = self.insert_stored_older_page(StoredOlderPage {
                    page: parsed,
                    lines: input.lines,
                    line_start_hrows: slice_hrows,
                    end_hrow: join_end_hrow,
                });
                return CandidateSearch::Joined(JoinResult::loaded(inserted));
            }

            if clear_candidate.is_none() && parsed.has_clear_divider() && parsed.sentinel_matched_person() {
                clear_candidate = Some(Box::new(StoredOlderPage {
                    page: parsed,
                    lines: input.lines,
                    line_start_hrows: slice_hrows,
                    end_hrow: join_end_hrow,
                }));
            }
        }

        CandidateSearch::NoSafeJoin { clear_candidate }
    }

    fn insert_clear_candidate(&mut self, cleared: StoredOlderPage) -> JoinResult {
        let inserted = self.insert_stored_older_page(cleared);
        if inserted {
            self.observed_clear_floor = self
                .older_store
                .iter()
                .rev()
                .find_map(|p| find_clear_divider_line(p.page.document()))
                .or(self.observed_clear_floor);
        }
        JoinResult {
            changed: inserted,
            reason: inserted.then_some(HistoryGenerationChangeReason::SessionCleared),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_fallback_older_slice(
        &mut self,
        new_start: u64,
        target_end_line: u64,
        fallback_join: u64,
        new_lines: &[TerminalLine],
        new_hrows: &[u64],
        end_hrow: u64,
        right_lines: &[TerminalLine],
        right_hrows: &[Option<u64>],
    ) -> JoinResult {
        let take_right = usize::try_from(fallback_join.saturating_sub(target_end_line))
            .unwrap_or(0)
            .min(right_lines.len());
        let (slice_lines, slice_hrows, join_end_hrow) =
            build_extended_slice(new_lines, new_hrows, end_hrow, right_lines, right_hrows, take_right);
        let sentinel = right_lines.get(take_right);
        let input = TerminalLines {
            base_line: new_start,
            lines: slice_lines,
        };
        self.record_op("older_page_parse");
        let parsed = parse_older_history_page(self.agent_kind, &input, sentinel, fallback_join);
        let is_clear = parsed.has_clear_divider();
        let inserted = self.insert_stored_older_page(StoredOlderPage {
            page: parsed,
            lines: input.lines,
            line_start_hrows: slice_hrows,
            end_hrow: join_end_hrow,
        });
        JoinResult {
            changed: inserted,
            reason: inserted.then_some(if is_clear {
                HistoryGenerationChangeReason::SessionCleared
            } else {
                HistoryGenerationChangeReason::PageLoaded
            }),
        }
    }

    fn merge_across_unsafe_seam(&mut self, args: MergeSeamArgs) -> JoinResult {
        if args.right_is_tail {
            let mut prefix_lines = args.new_lines;
            let mut prefix_hrows = args.new_hrows;
            if !self.merged_tail_prefix.is_empty() {
                prefix_lines.append(&mut self.merged_tail_prefix);
                prefix_hrows.append(&mut self.merged_tail_prefix_hrows);
            }
            self.merged_tail_prefix = prefix_lines;
            self.merged_tail_prefix_hrows = prefix_hrows;
            self.merged_tail_prefix_base = args.new_start;

            let merged_input = self.effective_tail_lines();
            self.record_op("tail_parse");
            let merged_tail = parse_tail_history_page(self.agent_kind, &merged_input);
            let is_clear = merged_tail.has_clear_divider();
            let clear_line = find_clear_divider_line(merged_tail.document());
            self.replace_paged_tail(merged_tail);
            if is_clear {
                self.older_store.clear();
                self.observed_clear_floor = clear_line;
            }
            return JoinResult {
                changed: true,
                reason: Some(if is_clear {
                    HistoryGenerationChangeReason::SessionCleared
                } else {
                    HistoryGenerationChangeReason::PageLoaded
                }),
            };
        }

        let right_idx = args.right_idx;
        let right_end = self.older_store[right_idx].range().end_line;
        let right_end_hrow = self.older_store[right_idx].end_hrow;
        let mut combined_lines = args.new_lines;
        combined_lines.extend(args.right_lines);
        let mut combined_hrows = args.new_hrows;
        for h in args.right_hrows {
            combined_hrows.push(h.unwrap_or(args.end_hrow));
        }

        let next_sentinel = self.sentinel_line_after(right_idx, right_end);

        let input = TerminalLines {
            base_line: args.new_start,
            lines: combined_lines,
        };
        self.record_op("older_page_parse");
        let merged_page = parse_older_history_page(self.agent_kind, &input, next_sentinel.as_ref(), right_end);
        let is_clear = merged_page.has_clear_divider();
        let clear_line = find_clear_divider_line(merged_page.document());

        self.older_store.remove(right_idx);
        self.older_store.insert(
            right_idx,
            StoredOlderPage {
                page: merged_page,
                lines: input.lines,
                line_start_hrows: combined_hrows,
                end_hrow: right_end_hrow,
            },
        );
        if is_clear {
            if right_idx > 0 {
                self.older_store.drain(..right_idx);
            }
            if let Some(line) = clear_line {
                self.observed_clear_floor = Some(self.observed_clear_floor.map_or(line, |cur| cur.max(line)));
            }
        }
        self.rebuild_paged_doc_from_store();
        JoinResult {
            changed: true,
            reason: Some(if is_clear {
                HistoryGenerationChangeReason::SessionCleared
            } else {
                HistoryGenerationChangeReason::PageLoaded
            }),
        }
    }
}

pub(super) fn candidate_person_lines(page: &HistoryPage, min_line: u64, slice_start: u64) -> Vec<u64> {
    let max_join = slice_start.saturating_add(MAX_HISTORY_PAGE_LINES as u64);
    let mut out = Vec::new();
    for block in page.blocks() {
        if !matches!(block.body, BlockBody::Person(_)) {
            continue;
        }
        let line = block.id.line();
        if line < min_line {
            continue;
        }
        if line > max_join {
            break;
        }
        out.push(line);
        if out.len() >= MAX_JOIN_CANDIDATES {
            break;
        }
    }
    out
}

pub(super) fn build_extended_slice(
    new_lines: &[TerminalLine],
    new_hrows: &[u64],
    end_hrow: u64,
    right_lines: &[TerminalLine],
    right_hrows: &[Option<u64>],
    take_right: usize,
) -> (Vec<TerminalLine>, Vec<u64>, u64) {
    let mut lines = Vec::with_capacity(new_lines.len() + take_right);
    lines.extend(new_lines.iter().cloned());
    lines.extend(right_lines.iter().take(take_right).cloned());

    let mut hrows = Vec::with_capacity(new_hrows.len() + take_right);
    hrows.extend(new_hrows.iter().copied());
    for h in right_hrows.iter().take(take_right) {
        hrows.push(h.unwrap_or(end_hrow));
    }

    let join_end_hrow = right_hrows.get(take_right).copied().flatten().unwrap_or(end_hrow);
    (lines, hrows, join_end_hrow)
}
