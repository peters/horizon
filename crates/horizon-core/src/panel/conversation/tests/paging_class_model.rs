//! Class-wide deterministic interleaving model test for `ConversationSource`
//! paging: 2,400 seeded sequences of 14 interleaved operations covering all 8
//! job kinds in every queue-permitted order, checking all 5 oracle invariants
//! after every step.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use horizon_conversation::reader::{ReaderLimits, TerminalLine, TerminalLines};
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, LineRange, document};

use super::super::worker::SteppedWorkerHarness;
use super::super::{
    CONVERSATION_MIN_BUILD_INTERVAL, ConversationSource, ConversationWorker, HistoryViewKey, PageRequestStatus,
    conversation_lock_row_budget,
};
use super::paging::{assert_contiguous_matches_one_shot, extract_full_terminal_lines_oracle};
use super::{feed_lines, make_mirror_terminal};
use crate::panel::{PanelId, PanelKind};
use crate::terminal::Terminal;

const CONVERSATION_CLEARED_LABEL: &str = "Conversation cleared";
const SEQUENCE_COUNT: usize = 2_400;
const OPS_PER_SEQUENCE: usize = 14;

fn find_clear_line(doc: &ConversationDocument) -> Option<u64> {
    doc.blocks
        .iter()
        .rev()
        .find(|b| matches!(&b.body, BlockBody::Divider(label) if label == CONVERSATION_CLEARED_LABEL))
        .map(|b| b.id.line())
}

struct ModelRng(u64);

impl ModelRng {
    const fn new(seed: u64) -> Self {
        Self(seed ^ 0x9E37_79B9_7F4A_7C15)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn range(&mut self, upper: usize) -> usize {
        if upper == 0 {
            return 0;
        }
        usize::try_from(self.next_u64() % (upper as u64)).unwrap_or(0)
    }
}

fn feed_compact_turn(terminal: &Terminal, kind: AgentKind, turn_idx: usize, variant: usize) {
    let mut raw = Vec::with_capacity(7);
    match kind {
        AgentKind::Claude => match variant % 3 {
            0 => {
                raw.push(format!("❯ Check tide-pool {turn_idx:04}"));
                raw.push(String::new());
                raw.push(format!("● Station {turn_idx:04} ok."));
                raw.push(String::new());
            }
            1 => {
                raw.push(format!("❯ Snippet {turn_idx:04}"));
                raw.push(String::new());
                raw.push("● Code:".to_owned());
                raw.push("  ```rust".to_owned());
                raw.push(format!("  fn s_{turn_idx:04}() {{}}"));
                raw.push("  ```".to_owned());
                raw.push(String::new());
            }
            _ => {
                let pad = "tide-pool-swell-".repeat(6);
                raw.push(format!("❯ Wide {turn_idx:04} {pad}"));
                raw.push(String::new());
                raw.push(format!("● Reply {turn_idx:04} {pad}"));
                raw.push(String::new());
            }
        },
        AgentKind::Codex => {
            if variant.is_multiple_of(2) {
                raw.push(format!("› Parcel {turn_idx:04}"));
                raw.push(String::new());
                raw.push(format!("• Verified {turn_idx:04}."));
                raw.push(String::new());
            } else {
                raw.push(format!("› Tool {turn_idx:04}"));
                raw.push(String::new());
                raw.push(format!("• Ran check {turn_idx:04}"));
                raw.push("  └ \x1b[32mok\x1b[0m".to_owned());
                raw.push(String::new());
            }
        }
        _ => unreachable!(),
    }
    if terminal.content_generation() > 0 {
        terminal.feed_test_bytes(b"\r\n");
    }
    let refs: Vec<&str> = raw.iter().map(String::as_str).collect();
    feed_lines(terminal, &refs);
}

fn feed_compact_clear(terminal: &Terminal, kind: AgentKind) {
    if terminal.content_generation() > 0 {
        terminal.feed_test_bytes(b"\r\n");
    }
    match kind {
        AgentKind::Claude => feed_lines(
            terminal,
            &[
                " \x1b[38;5;209m▐▛███▛█\x1b[0m   Claude Code v2.1.99",
                " \x1b[38;5;209m▝▜█████▛\x1b[0m  Opus 5.5 · Claude Max",
                "",
                "\x1b[38;5;250m❯ /clear\x1b[0m",
                "",
            ],
        ),
        AgentKind::Codex => feed_lines(terminal, &["› /clear", "", "• Context cleared.", ""]),
        _ => unreachable!(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PageSetSig {
    older_ranges: Vec<LineRange>,
    merged_prefix_oldest: Option<u64>,
    clear_line: Option<u64>,
}

struct ClassModelOracle {
    kind: AgentKind,
    max_older_pages: usize,
    snaps_by_seq: HashMap<u64, Vec<TerminalLine>>,
    cached_full_doc: Option<(u64, u64, ConversationDocument)>,
    seen_keys: HashMap<HistoryViewKey, ConversationDocument>,
    prev_gen: u64,
    prev_tail_rev: u64,
    prev_page_set: Option<PageSetSig>,
    prev_doc: Option<Arc<ConversationDocument>>,
}

impl ClassModelOracle {
    fn new(kind: AgentKind, max_older_pages: usize) -> Self {
        Self {
            kind,
            max_older_pages,
            snaps_by_seq: HashMap::new(),
            cached_full_doc: None,
            seen_keys: HashMap::new(),
            prev_gen: 0,
            prev_tail_rev: 0,
            prev_page_set: None,
            prev_doc: None,
        }
    }

    fn record_submitted_snap(&mut self, seq: u64, terminal: &Terminal) {
        let lines = extract_full_terminal_lines_oracle(terminal, 0).lines;
        self.snaps_by_seq.insert(seq, lines);
    }

    fn full_one_shot(&mut self, applied_seq: u64, live_end: u64) -> Option<&ConversationDocument> {
        let hit = self
            .cached_full_doc
            .as_ref()
            .is_some_and(|(seq, end, _)| *seq == applied_seq && *end == live_end);
        if !hit {
            let full_lines = self.snaps_by_seq.get(&applied_seq)?;
            if full_lines.len() > ReaderLimits::MAX_PARSED_LINES {
                self.cached_full_doc = None;
                return None;
            }
            let full_base = live_end.saturating_sub(full_lines.len() as u64);
            let full_terminal = TerminalLines {
                base_line: full_base,
                lines: full_lines.clone(),
            };
            let built = document::build(self.kind, &full_terminal, None);
            self.cached_full_doc = Some((applied_seq, live_end, built));
        }
        self.cached_full_doc.as_ref().map(|(_, _, doc)| doc)
    }

    fn check_all_oracles(
        &mut self,
        label: &str,
        cols: u16,
        terminal: &Terminal,
        source: &mut ConversationSource,
        worker: &ConversationWorker,
    ) {
        let budget = conversation_lock_row_budget(usize::from(cols));
        assert!(source.last_tail_lock_rows_read() <= budget, "{label}: tail lock budget");
        assert!(source.last_page_lock_rows_read() <= budget, "{label}: page lock budget");
        assert!(
            source.older_page_count() <= self.max_older_pages,
            "{label}: older_page_count exceeded max"
        );

        let key = source.history_view_key();
        assert!(key.history_generation >= self.prev_gen, "{label}: generation regressed");

        let Some(view) = source.history_view() else {
            assert!(!source.has_more_history_above(), "{label}: no view yet has_more");
            if source.current().is_none() {
                assert!(source.loaded_page_ranges().is_empty());
                assert_eq!(source.older_page_count(), 0);
                assert_eq!(source.oldest_loaded_line(), None);
            }
            self.prev_gen = key.history_generation;
            self.prev_tail_rev = key.tail_revision;
            self.prev_page_set = None;
            self.prev_doc = None;
            return;
        };

        self.check_view_integrity(label, key, &view.document);
        let ranges = Self::check_ranges_and_status_membership(label, source, &view.document);

        let oldest = ranges[0].start_line;
        let live_end = ranges[ranges.len() - 1].end_line;
        let applied_seq = source.last_applied_seq();
        let full_len = self
            .snaps_by_seq
            .get(&applied_seq)
            .unwrap_or_else(|| panic!("{label}: missing snap for seq={applied_seq}"))
            .len();
        assert!(
            live_end >= full_len as u64,
            "{label}: live_end {live_end} < full_len {full_len} (ranges={ranges:?}, applied_seq={applied_seq})"
        );
        let full_base = live_end - full_len as u64;
        assert!(oldest >= full_base, "{label}: oldest {oldest} < full_base {full_base}");

        let view_clear = find_clear_line(&view.document);
        let full_doc = self.full_one_shot(applied_seq, live_end).cloned();

        self.check_one_shot_and_gap_parity(
            label,
            applied_seq,
            full_base,
            &ranges,
            view_clear,
            &view.document,
            full_doc.as_ref(),
        );
        check_request_containing_and_top_reached(
            label,
            terminal,
            source,
            worker,
            full_base,
            &ranges,
            view_clear,
            &view.document,
            full_doc.as_ref(),
        );
        self.check_generation_bump(label, source, key, &ranges, view_clear, &view.document);
    }

    fn check_view_integrity(&mut self, label: &str, key: HistoryViewKey, doc: &ConversationDocument) {
        assert_eq!(doc.revision, key.tail_revision, "{label}: I3 revision mismatch");
        assert_eq!(doc.validate(), Ok(()), "{label}: validate() failed");
        for w in doc.blocks.windows(2) {
            assert!(w[0].id < w[1].id, "{label}: non-ascending BlockIds");
        }
        if let Some(prev) = self.seen_keys.get(&key) {
            assert_eq!(prev, doc, "{label}: I3 key {key:?} returned different doc");
        } else {
            self.seen_keys.insert(key, doc.clone());
        }
    }

    fn check_ranges_and_status_membership(
        label: &str,
        source: &ConversationSource,
        doc: &ConversationDocument,
    ) -> Vec<LineRange> {
        let ranges = source.loaded_page_ranges().to_vec();
        assert!(!ranges.is_empty(), "{label}: view present but ranges empty");
        assert_eq!(
            source.older_page_count() + 1,
            ranges.len(),
            "{label}: older_page_count + 1 != loaded_page_ranges.len()"
        );
        assert_eq!(source.oldest_loaded_line(), Some(ranges[0].start_line));
        for w in ranges.windows(2) {
            assert!(
                w[0].start_line <= w[0].end_line && w[0].end_line <= w[1].start_line,
                "{label}: ranges not ascending/disjoint: {ranges:?}"
            );
        }
        // Oracle (1) direction A: every block in history_view() lies inside status ranges.
        for block in &doc.blocks {
            assert!(
                ranges.iter().any(|r| r.contains_line(block.id.line())),
                "{label}: Oracle (1) block line {} outside ranges {ranges:?}",
                block.id.line()
            );
        }
        ranges
    }

    #[allow(clippy::too_many_arguments)]
    fn check_one_shot_and_gap_parity(
        &self,
        label: &str,
        applied_seq: u64,
        full_base: u64,
        ranges: &[LineRange],
        view_clear: Option<u64>,
        doc: &ConversationDocument,
        full_doc: Option<&ConversationDocument>,
    ) {
        let oldest = ranges[0].start_line;
        let live_end = ranges[ranges.len() - 1].end_line;
        let contiguous = ranges.windows(2).all(|w| w[0].end_line == w[1].start_line);

        // Oracle (4) + Oracle (1) direction B: contiguous view == one-shot parse.
        if contiguous && live_end.saturating_sub(oldest) <= ReaderLimits::MAX_PARSED_LINES as u64 {
            let full_lines = &self.snaps_by_seq[&applied_seq];
            let start_idx = usize::try_from(oldest - full_base).expect("start_idx");
            let slice = TerminalLines {
                base_line: oldest,
                lines: full_lines[start_idx..].to_vec(),
            };
            let expected = document::build(self.kind, &slice, None);
            assert_eq!(
                doc.blocks, expected.blocks,
                "{label}: Oracle (4) blocks diverged for [{oldest}, {live_end}) (ranges={ranges:?}, applied_seq={applied_seq}, full_base={full_base})"
            );
            assert_eq!(doc.has_conversation_form, expected.has_conversation_form);
            assert_eq!(doc.status, expected.status);
            assert_eq!(doc.permission_prompt, expected.permission_prompt);
            assert_eq!(doc.agent_sent_files, expected.agent_sent_files);
        } else if let Some(full) = full_doc {
            // Oracle (1) direction B for gapped views: every loaded range above
            // the clear divider holds its Person turns in history_view().
            let min_clear = view_clear.unwrap_or(0);
            for r in ranges {
                for block in &full.blocks {
                    let line = block.id.line();
                    if r.contains_line(line) && line >= min_clear && matches!(block.body, BlockBody::Person(_)) {
                        assert!(
                            doc.blocks.iter().any(|b| b.id.line() == line),
                            "{label}: Oracle (1) Person block at line {line} in {r:?} missing from gapped view"
                        );
                    }
                }
            }
        }
    }

    fn check_generation_bump(
        &mut self,
        label: &str,
        source: &ConversationSource,
        key: HistoryViewKey,
        ranges: &[LineRange],
        view_clear: Option<u64>,
        doc: &Arc<ConversationDocument>,
    ) {
        let older_count = source.older_page_count();
        let older_ranges = ranges[..older_count].to_vec();
        let merged_prefix_oldest = source
            .has_merged_tail_prefix()
            .then(|| ranges.last().map_or(ranges[0].start_line, |r| r.start_line));
        let cur_set = PageSetSig {
            older_ranges,
            merged_prefix_oldest,
            clear_line: view_clear,
        };
        if let Some(prev_set) = &self.prev_page_set {
            let set_changed = prev_set.older_ranges != cur_set.older_ranges
                || prev_set.merged_prefix_oldest != cur_set.merged_prefix_oldest
                || (prev_set.clear_line != cur_set.clear_line && cur_set.clear_line.is_some());
            if set_changed {
                assert!(
                    key.history_generation > self.prev_gen,
                    "{label}: Oracle (5) page set changed ({prev_set:?} -> {cur_set:?}) without bumping generation (prev_gen={}, cur_gen={}, prev_rev={}, cur_rev={}, ranges={ranges:?})",
                    self.prev_gen,
                    key.history_generation,
                    self.prev_tail_rev,
                    key.tail_revision,
                );
            }
        }
        if let Some(prev_doc) = &self.prev_doc
            && key.tail_revision == self.prev_tail_rev
            && prev_doc.as_ref() != doc.as_ref()
        {
            assert!(
                key.history_generation > self.prev_gen,
                "{label}: Oracle (5)/I3 doc changed at same tail_revision without bumping generation"
            );
        }

        self.prev_gen = key.history_generation;
        self.prev_tail_rev = key.tail_revision;
        self.prev_page_set = Some(cur_set);
        self.prev_doc = Some(Arc::clone(doc));
    }
}

#[allow(clippy::too_many_arguments)]
fn check_request_containing_and_top_reached(
    label: &str,
    terminal: &Terminal,
    source: &mut ConversationSource,
    worker: &ConversationWorker,
    full_base: u64,
    ranges: &[LineRange],
    view_clear: Option<u64>,
    doc: &ConversationDocument,
    full_doc: Option<&ConversationDocument>,
) {
    let oldest = ranges[0].start_line;

    // Oracle (2): pre-clear lines are never AlreadyLoaded; every loaded line
    // at or above the clear divider returns AlreadyLoaded and its block is present.
    if let Some(clear_line) = view_clear
        && clear_line > full_base
    {
        assert_ne!(
            source.request_page_containing(clear_line - 1, terminal, worker),
            PageRequestStatus::AlreadyLoaded,
            "{label}: Oracle (2) pre-clear line returned AlreadyLoaded"
        );
    }
    let mut probe_lines = Vec::with_capacity(ranges.len() * 2 + 16);
    for r in ranges {
        if !r.is_empty() {
            probe_lines.push(r.start_line);
            probe_lines.push(r.end_line - 1);
        }
    }
    if let Some(full) = full_doc {
        for b in &full.blocks {
            let line = b.id.line();
            if ranges.iter().any(|r| r.contains_line(line)) {
                probe_lines.push(line);
            }
        }
    }
    probe_lines.sort_unstable();
    probe_lines.dedup();
    let effective_clear = view_clear.or_else(|| full_doc.and_then(find_clear_line));
    for line in probe_lines {
        if view_clear.is_some_and(|c| line < c) {
            assert_ne!(
                source.request_page_containing(line, terminal, worker),
                PageRequestStatus::AlreadyLoaded,
                "{label}: Oracle (2) pre-clear line {line} returned AlreadyLoaded"
            );
            continue;
        }
        let got = source.request_page_containing(line, terminal, worker);
        if effective_clear.is_some_and(|c| line < c) {
            // Line sits before an already-observed `/clear` whose banner has
            // not yet been paged in: `NotLoaded` is valid; if `AlreadyLoaded`
            // is returned (clear floor not yet observed), `line` must still be
            // inside `ranges`.
            assert!(
                matches!(got, PageRequestStatus::NotLoaded | PageRequestStatus::AlreadyLoaded),
                "{label}: Oracle (2) pre-clear line {line} returned unexpected {got:?}"
            );
            continue;
        }
        assert_eq!(
            got,
            PageRequestStatus::AlreadyLoaded,
            "{label}: Oracle (2) loaded line {line} got {got:?} (ranges={ranges:?}, view_clear={view_clear:?}, effective_clear={effective_clear:?}, full_base={full_base}, has_more={})",
            source.has_more_history_above(),
        );
        if let Some(full) = full_doc
            && full
                .blocks
                .iter()
                .any(|b| b.id.line() == line && matches!(b.body, BlockBody::Person(_)))
        {
            assert!(
                doc.blocks.iter().any(|b| b.id.line() == line),
                "{label}: Oracle (2) AlreadyLoaded line {line} missing from history_view()"
            );
        }
    }

    // Oracle (3): has_more_history_above() == false implies view holds the top page.
    if !source.has_more_history_above() {
        let at_grid_top = oldest == full_base;
        let at_clear_top = view_clear.is_some_and(|c| oldest <= c);
        assert!(
            at_grid_top || at_clear_top,
            "{label}: Oracle (3) has_more_history_above() == false yet oldest={oldest} > full_base={full_base} and view_clear={view_clear:?}"
        );
        if at_grid_top
            && let Some(full) = full_doc
            && let Some(expected_first) = full.blocks.first()
        {
            assert_eq!(
                doc.blocks.first().map(|b| b.id),
                Some(expected_first.id),
                "{label}: Oracle (3) at grid top yet first block missing"
            );
        }
        if let Some(clear_line) = view_clear
            && at_clear_top
        {
            assert_eq!(
                doc.blocks.first().map(|b| b.id.line()),
                Some(clear_line),
                "{label}: Oracle (3) at clear top yet first block differs"
            );
        }
    }
}

fn step_scheduler(rng: &mut ModelRng, harness: &mut SteppedWorkerHarness, source: &mut ConversationSource) {
    match rng.range(7) {
        0 => {}
        1 => {
            let _ = harness.dequeue_next();
        }
        2 => {
            let _ = harness.step_one();
        }
        3 => {
            let _ = harness.step_one();
            let _ = source.poll();
        }
        4 => {
            harness.drain_all();
        }
        5 => {
            let _ = source.poll();
        }
        _ => {
            harness.drain_all();
            let _ = source.poll();
        }
    }
}

fn pick_keep_range(rng: &mut ModelRng, source: &ConversationSource) -> LineRange {
    let ranges = source.loaded_page_ranges();
    let live_end = ranges.last().map_or(64, |r| r.end_line).max(1);
    match rng.range(6) {
        0 | 1 => LineRange::new(0, live_end),
        2 => ranges.last().copied().unwrap_or_else(|| LineRange::new(0, live_end)),
        3 => {
            let oldest = ranges.first().map_or(0, |r| r.start_line);
            LineRange::new(oldest.saturating_sub(12), oldest.saturating_add(10))
        }
        4 if !ranges.is_empty() => ranges[rng.range(ranges.len())],
        _ => {
            let a = rng.next_u64() % live_end;
            let b = (a + 1 + (rng.next_u64() % 16)).min(live_end);
            LineRange::new(a, b)
        }
    }
}

struct SequenceCtx<'a> {
    agent_kind: AgentKind,
    max_older_pages: usize,
    rows: u16,
    cols: u16,
    turn_idx: usize,
    clock: Instant,
    terminal: &'a mut Terminal,
    source: &'a mut ConversationSource,
    harness: &'a mut SteppedWorkerHarness,
    oracle: &'a mut ClassModelOracle,
}

impl SequenceCtx<'_> {
    fn submit_update(&mut self) {
        self.clock += CONVERSATION_MIN_BUILD_INTERVAL;
        let prev_seq = self.source.next_request_seq();
        self.source
            .update_at(self.terminal, self.harness.worker(), true, true, self.clock);
        if self.source.next_request_seq() > prev_seq {
            self.oracle
                .record_submitted_snap(self.source.next_request_seq(), self.terminal);
        }
    }

    fn apply_op(&mut self, rng: &mut ModelRng, label: &str, op: usize) {
        match op {
            0..=21 => {
                let _ = self.source.request_older_page(self.terminal, self.harness.worker());
            }
            22..=37 => {
                let live_end = self.source.loaded_page_ranges().last().map_or(0, |r| r.end_line);
                if live_end > 0 {
                    let target = rng.next_u64() % (live_end + 4);
                    let _ = self
                        .source
                        .request_page_containing(target, self.terminal, self.harness.worker());
                }
            }
            38..=53 => {
                let keep = pick_keep_range(rng, self.source);
                let _ = self.source.release_outside(keep, self.harness.worker());
            }
            54..=69 => {
                let keep = pick_keep_range(rng, self.source);
                let cap = match rng.range(3) {
                    0 => 1,
                    1 => 2,
                    _ => self.max_older_pages,
                };
                let _ = self.source.enforce_history_window(keep, cap, self.harness.worker());
            }
            70..=82 => {
                if rng.range(4) == 0 {
                    let row_choices = [12u16, 16, 22, 26];
                    self.rows = row_choices[rng.range(row_choices.len())];
                    self.terminal.resize_test_grid(self.rows, self.cols);
                } else {
                    for _ in 0..=rng.range(3) {
                        let v = rng.range(3);
                        feed_compact_turn(self.terminal, self.agent_kind, self.turn_idx, v);
                        self.turn_idx += 1;
                    }
                }
                self.submit_update();
            }
            83..=88 => {
                feed_compact_clear(self.terminal, self.agent_kind);
                for _ in 0..=rng.range(2) {
                    let v = rng.range(3);
                    feed_compact_turn(self.terminal, self.agent_kind, self.turn_idx, v);
                    self.turn_idx += 1;
                }
                self.submit_update();
            }
            89..=94 => {
                if rng.range(3) == 0 {
                    self.terminal.feed_test_bytes(b"\x1bc\x1b[3J");
                    for _ in 0..4 {
                        let v = rng.range(2);
                        feed_compact_turn(self.terminal, self.agent_kind, self.turn_idx, v);
                        self.turn_idx += 1;
                    }
                } else {
                    let col_choices = [64u16, 80, 96, 112];
                    self.cols = col_choices[rng.range(col_choices.len())];
                    self.terminal.resize_test_grid(self.rows, self.cols);
                }
                self.submit_update();
            }
            _ => {
                self.source.reset(Some(self.harness.worker()));
                self.oracle.check_all_oracles(
                    &format!("{label}/after_reset"),
                    self.cols,
                    self.terminal,
                    self.source,
                    self.harness.worker(),
                );
                if rng.range(2) == 0 {
                    self.submit_update();
                }
            }
        }
    }
}

fn run_one_interleaved_sequence(seq_idx: usize) {
    let (panel_kind, agent_kind) = if seq_idx % 4 == 3 {
        (PanelKind::Codex, AgentKind::Codex)
    } else {
        (PanelKind::Claude, AgentKind::Claude)
    };
    let mut rng = ModelRng::new(0x52F1_0001_u64.wrapping_add(seq_idx as u64));
    let mut harness = ConversationWorker::new_stepped();
    let max_older_pages = 3usize;
    let mut terminal = make_mirror_terminal(16, 80, 120);
    let mut source = ConversationSource::new(PanelId(5000 + seq_idx as u64), panel_kind);
    source.set_test_paging_limits(20, 10, max_older_pages);
    let mut oracle = ClassModelOracle::new(agent_kind, max_older_pages);

    let mut ctx = SequenceCtx {
        agent_kind,
        max_older_pages,
        rows: 16,
        cols: 80,
        turn_idx: 0,
        clock: Instant::now(),
        terminal: &mut terminal,
        source: &mut source,
        harness: &mut harness,
        oracle: &mut oracle,
    };

    let init_turns = 10 + rng.range(5);
    for _ in 0..init_turns {
        let v = rng.range(3);
        feed_compact_turn(ctx.terminal, ctx.agent_kind, ctx.turn_idx, v);
        ctx.turn_idx += 1;
    }
    ctx.submit_update();
    ctx.harness.drain_all();
    ctx.source.poll();
    ctx.oracle.check_all_oracles(
        &format!("seq={seq_idx}/init"),
        ctx.cols,
        ctx.terminal,
        ctx.source,
        ctx.harness.worker(),
    );

    for step in 0..OPS_PER_SEQUENCE {
        let op = rng.range(100);
        let label = format!("seq={seq_idx}/step={step}/op={op}");
        if rng.range(3) == 0 {
            let _ = ctx.harness.dequeue_next();
        }
        ctx.apply_op(&mut rng, &label, op);
        ctx.oracle.check_all_oracles(
            &format!("{label}/pre_sched"),
            ctx.cols,
            ctx.terminal,
            ctx.source,
            ctx.harness.worker(),
        );
        step_scheduler(&mut rng, ctx.harness, ctx.source);
        ctx.oracle.check_all_oracles(
            &format!("{label}/post_sched"),
            ctx.cols,
            ctx.terminal,
            ctx.source,
            ctx.harness.worker(),
        );
    }

    ctx.harness.drain_all();
    ctx.source.poll();
    ctx.oracle.check_all_oracles(
        &format!("seq={seq_idx}/final"),
        ctx.cols,
        ctx.terminal,
        ctx.source,
        ctx.harness.worker(),
    );
    if ctx.source.is_settled(ctx.terminal) && ctx.source.history_view().is_some() {
        assert_contiguous_matches_one_shot(
            &format!("seq={seq_idx}/final_live"),
            ctx.agent_kind,
            ctx.terminal,
            ctx.source,
        );
    }
}

#[test]
fn class_model_2400_interleaved_sequences_preserve_atomic_status_doc_and_generation() {
    for seq_idx in 0..SEQUENCE_COUNT {
        run_one_interleaved_sequence(seq_idx);
    }
}
