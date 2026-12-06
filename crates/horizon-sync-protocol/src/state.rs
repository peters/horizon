use std::collections::{BTreeMap, VecDeque};
use std::ops::Deref;

use crate::{
    LineLogBatch, MAX_BATCH_ANSI_BYTES, MAX_BATCH_LINES, MAX_SCROLLBACK_PAGE_LIMIT, MAX_SYNC_LINE_BYTES,
    MAX_SYNC_PANEL_ANSI_BYTES, MAX_SYNC_SCROLLBACK_LINES, PanelSyncCursor, ScreenSnapshot, ScrollbackPageRequest,
    ScrollbackPageResponse, sanitize_ansi_sgr_line,
};

const MAX_REORDER_BATCHES: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetentionPolicy {
    pub max_lines: usize,
    pub max_bytes: usize,
}

impl RetentionPolicy {
    #[must_use]
    pub fn new(max_lines: usize, max_bytes: usize) -> Self {
        let (max_lines, max_bytes) = (max_lines.max(1), max_bytes.max(MAX_SYNC_LINE_BYTES));
        Self { max_lines, max_bytes }
    }
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self::new(MAX_SYNC_SCROLLBACK_LINES, MAX_SYNC_PANEL_ANSI_BYTES)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CatchUpPlan {
    pub log_batches: Vec<LineLogBatch>,
    pub screen_snapshot: Option<ScreenSnapshot>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogApplyOutcome {
    Applied { epoch_reset: bool, appended_lines: usize },
    NeedCatchUp { epoch: u64, from_line_no: u64 },
    StaleEpoch(u64),
    Rejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenApplyOutcome {
    Applied {
        epoch_reset: bool,
        catch_up_from: Option<u64>,
    },
    Stale(u64, u64),
    Rejected,
}

/// Per-panel scrollback log and latest screen state, shared via [`Deref`] on [`PanelMirrorState`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PanelPublisherState {
    node_id: String,
    panel_id: String,
    epoch: u64,
    base_line_no: u64,
    tail_line_no: u64,
    lines: VecDeque<String>,
    bytes: usize,
    retention: RetentionPolicy,
    screen: Option<ScreenSnapshot>,
}

impl PanelPublisherState {
    #[must_use]
    pub fn new(node_id: impl Into<String>, panel_id: impl Into<String>) -> Self {
        Self::with_retention(node_id, panel_id, RetentionPolicy::default())
    }

    #[must_use]
    pub fn with_retention(node_id: impl Into<String>, panel_id: impl Into<String>, retention: RetentionPolicy) -> Self {
        Self::with_epoch(node_id, panel_id, 1, retention)
    }

    fn with_epoch(n: impl Into<String>, p: impl Into<String>, epoch: u64, retention: RetentionPolicy) -> Self {
        Self {
            node_id: n.into(),
            panel_id: p.into(),
            epoch,
            retention,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    #[must_use]
    pub fn base_line_no(&self) -> u64 {
        self.base_line_no
    }
    #[must_use]
    pub fn tail_line_no(&self) -> u64 {
        self.tail_line_no
    }
    #[must_use]
    pub fn known_screen_rev(&self) -> u64 {
        self.screen.as_ref().map_or(0, |scr| scr.screen_rev)
    }
    #[must_use]
    pub fn scrollback(&self) -> &VecDeque<String> {
        &self.lines
    }
    #[must_use]
    pub fn screen(&self) -> Option<&ScreenSnapshot> {
        self.screen.as_ref()
    }

    pub fn push_scrollback_lines(&mut self, raw_lines: &[String]) -> Vec<LineLogBatch> {
        let prev_tail = self.tail_line_no;
        let clean: Vec<String> = raw_lines.iter().map(|line| sanitize_ansi_sgr_line(line)).collect();
        let _ = self.append_clean(&clean);
        self.slice_batches(prev_tail.max(self.base_line_no), self.tail_line_no, MAX_BATCH_LINES)
    }

    pub fn update_screen(&mut self, dims: (u32, u32), cursor: (u32, u32), vis: bool, raw: &[String]) -> ScreenSnapshot {
        let rev = self.known_screen_rev().saturating_add(1);
        self.set_canonical_screen(rev, dims, cursor, vis, raw);
        self.stamped_screen().unwrap_or_default()
    }

    pub fn bump_epoch(&mut self, dims: (u32, u32), cursor: (u32, u32), vis: bool, raw: &[String]) -> ScreenSnapshot {
        self.reset_epoch(self.epoch.saturating_add(1));
        self.update_screen(dims, cursor, vis, raw)
    }

    #[must_use]
    pub fn catch_up_for_cursor(&self, cursor: &PanelSyncCursor, max_batch_lines: usize) -> CatchUpPlan {
        let from_line = if cursor.epoch == self.epoch {
            cursor.acked_line_no.max(self.base_line_no).min(self.tail_line_no)
        } else if cursor.max_catchup_lines > 0 {
            let window = u64::from(cursor.max_catchup_lines);
            self.tail_line_no.saturating_sub(window).max(self.base_line_no)
        } else {
            self.base_line_no
        };
        let cap = max_batch_lines.clamp(1, MAX_BATCH_LINES);
        let mut log_batches = self.slice_batches(from_line, self.tail_line_no, cap);
        if cursor.epoch != self.epoch && cursor.max_catchup_lines > 0 {
            for batch in &mut log_batches {
                batch.base_line_no = from_line;
            }
        }
        let need_screen = cursor.epoch != self.epoch || cursor.known_screen_rev < self.known_screen_rev();
        let screen_snapshot = need_screen.then(|| self.stamped_screen()).flatten();
        CatchUpPlan {
            log_batches,
            screen_snapshot,
        }
    }

    #[must_use]
    pub fn page_scrollback(&self, req: &ScrollbackPageRequest) -> Option<ScrollbackPageResponse> {
        (req.epoch == self.epoch).then(|| {
            let end = req.end_line_no_exclusive.min(self.tail_line_no).max(self.base_line_no);
            let lim = u64::from(req.limit.clamp(1, MAX_SCROLLBACK_PAGE_LIMIT));
            let min_start = end.saturating_sub(lim).max(self.base_line_no);
            let s_idx = usize::try_from(min_start.saturating_sub(self.base_line_no)).unwrap_or(0);
            let e_idx = usize::try_from(end.saturating_sub(self.base_line_no)).unwrap_or(0);
            let mut lines = take_budgeted(self.lines.iter().take(e_idx).skip(s_idx).rev(), MAX_BATCH_LINES);
            lines.reverse();
            let start = end.saturating_sub(lines.len() as u64);
            ScrollbackPageResponse {
                node_id: self.node_id.clone(),
                panel_id: self.panel_id.clone(),
                epoch: self.epoch,
                base_line_no: self.base_line_no,
                start_line_no: start,
                lines,
                has_more_older: start > self.base_line_no,
                request_id: req.request_id,
            }
        })
    }

    fn set_canonical_screen(&mut self, rev: u64, dims: (u32, u32), cur: (u32, u32), vis: bool, raw: &[String]) {
        let (rows, cols) = (dims.0.max(1), dims.1.max(2));
        let clean = |line: &String| sanitize_ansi_sgr_line(line);
        let lines = raw.iter().take(rows as usize).map(clean).collect();
        self.screen = Some(ScreenSnapshot {
            node_id: self.node_id.clone(),
            panel_id: self.panel_id.clone(),
            epoch: self.epoch,
            screen_rev: rev,
            rows,
            cols,
            cursor_row: cur.0.min(rows.saturating_sub(1)),
            cursor_col: cur.1.min(cols),
            cursor_visible: vis,
            lines,
            ..Default::default()
        });
    }

    fn stamped_screen(&self) -> Option<ScreenSnapshot> {
        let mut s = self.screen.clone()?;
        (s.base_line_no, s.tail_line_no) = (self.base_line_no, self.tail_line_no);
        Some(s)
    }

    fn matches_panel(&self, node_id: &str, panel_id: &str, epoch: u64) -> bool {
        epoch > 0 && node_id == self.node_id && panel_id == self.panel_id
    }

    fn reset_epoch(&mut self, epoch: u64) {
        self.epoch = epoch;
        (self.base_line_no, self.tail_line_no, self.bytes, self.screen) = (0, 0, 0, None);
        self.lines.clear();
    }

    fn append_clean(&mut self, clean: &[String]) -> usize {
        let mut added = 0usize;
        for line in clean {
            let Some(next) = self.tail_line_no.checked_add(1) else {
                break;
            };
            self.bytes = self.bytes.saturating_add(line.len());
            self.lines.push_back(line.clone());
            (self.tail_line_no, added) = (next, added + 1);
        }
        let over = |n: usize, b: usize, r: RetentionPolicy| n > 1 && (n > r.max_lines || b > r.max_bytes);
        while over(self.lines.len(), self.bytes, self.retention) {
            self.bytes = self.bytes.saturating_sub(self.lines.pop_front().map_or(0, |s| s.len()));
            self.base_line_no = self.base_line_no.saturating_add(1);
        }
        added
    }

    fn advance_floor_to(&mut self, floor: u64) {
        let diff = floor.saturating_sub(self.base_line_no);
        let drop_n = usize::try_from(diff).unwrap_or(self.lines.len()).min(self.lines.len());
        for removed in self.lines.drain(..drop_n) {
            self.bytes = self.bytes.saturating_sub(removed.len());
        }
        (self.base_line_no, self.tail_line_no) = (self.base_line_no.max(floor), self.tail_line_no.max(floor));
    }

    fn slice_batches(&self, from_line: u64, to_line: u64, batch_cap: usize) -> Vec<LineLogBatch> {
        let mut cursor = from_line.max(self.base_line_no);
        let (end, mut batches) = (to_line.min(self.tail_line_no), Vec::new());
        while cursor < end {
            let offset = usize::try_from(cursor.saturating_sub(self.base_line_no)).unwrap_or(self.lines.len());
            let rem = usize::try_from(end.saturating_sub(cursor))
                .unwrap_or(batch_cap)
                .min(batch_cap);
            let lines = take_budgeted(self.lines.iter().skip(offset), rem);
            if lines.is_empty() {
                break;
            }
            let added = lines.len() as u64;
            batches.push(LineLogBatch {
                node_id: self.node_id.clone(),
                panel_id: self.panel_id.clone(),
                epoch: self.epoch,
                base_line_no: self.base_line_no,
                start_line_no: cursor,
                lines,
            });
            cursor = cursor.saturating_add(added);
        }
        batches
    }
}

fn take_budgeted<'a>(iter: impl Iterator<Item = &'a String>, max_count: usize) -> Vec<String> {
    let (mut out, mut bytes) = (Vec::new(), 0usize);
    for line in iter.take(max_count) {
        if !out.is_empty() && bytes.saturating_add(line.len()) > MAX_BATCH_ANSI_BYTES {
            break;
        }
        bytes = bytes.saturating_add(line.len());
        out.push(line.clone());
    }
    out
}

/// Deterministic, loss/duplicate/reorder-resilient mirror reducer for one panel.
#[derive(Clone, Debug, Default)]
pub struct PanelMirrorState {
    core: PanelPublisherState,
    advertised_tail_line_no: u64,
    pending_batches: BTreeMap<u64, Vec<String>>,
}

impl Deref for PanelMirrorState {
    type Target = PanelPublisherState;
    fn deref(&self) -> &Self::Target {
        &self.core
    }
}

impl PanelMirrorState {
    #[must_use]
    pub fn new(node_id: impl Into<String>, panel_id: impl Into<String>) -> Self {
        Self::with_retention(node_id, panel_id, RetentionPolicy::default())
    }

    #[must_use]
    pub fn with_retention(node_id: impl Into<String>, panel_id: impl Into<String>, retention: RetentionPolicy) -> Self {
        let core = PanelPublisherState::with_epoch(node_id, panel_id, 0, retention);
        Self {
            core,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn sync_cursor(&self) -> PanelSyncCursor {
        PanelSyncCursor {
            node_id: self.core.node_id.clone(),
            panel_id: self.core.panel_id.clone(),
            epoch: self.core.epoch,
            acked_line_no: self.core.tail_line_no,
            known_screen_rev: self.core.known_screen_rev(),
            ..Default::default()
        }
    }

    #[must_use]
    pub fn needs_catch_up(&self) -> Option<PanelSyncCursor> {
        (self.has_log_gap() || (self.core.epoch > 0 && self.core.screen.is_none())).then(|| self.sync_cursor())
    }

    pub fn apply_line_log_batch(&mut self, b: &LineLogBatch) -> LogApplyOutcome {
        let ok = self.core.matches_panel(&b.node_id, &b.panel_id, b.epoch) && b.start_line_no >= b.base_line_no;
        let Some(batch_end) = ok.then(|| b.start_line_no.checked_add(b.lines.len() as u64)).flatten() else {
            return LogApplyOutcome::Rejected;
        };
        if b.epoch < self.core.epoch {
            return LogApplyOutcome::StaleEpoch(self.core.epoch);
        }
        let clean: Vec<String> = b.lines.iter().map(|line| sanitize_ansi_sgr_line(line)).collect();
        let (epoch_reset, mut appended) = self.accept_epoch_and_floor(b.epoch, b.base_line_no, batch_end);
        if batch_end > self.core.tail_line_no {
            if b.start_line_no > self.core.tail_line_no {
                self.buffer_future_batch(b.start_line_no, clean);
            } else {
                let skip = slice_skip(self.core.tail_line_no, b.start_line_no, clean.len());
                appended += self.core.append_clean(&clean[skip..]) + self.drain_pending_batches();
            }
        }
        if self.has_log_gap() {
            let (epoch, from_line_no) = (self.core.epoch, self.core.tail_line_no);
            LogApplyOutcome::NeedCatchUp { epoch, from_line_no }
        } else {
            LogApplyOutcome::Applied {
                epoch_reset,
                appended_lines: appended,
            }
        }
    }

    pub fn apply_screen_snapshot(&mut self, s: &ScreenSnapshot) -> ScreenApplyOutcome {
        let valid = self.core.matches_panel(&s.node_id, &s.panel_id, s.epoch)
            && s.screen_rev > 0
            && s.rows > 0
            && s.cols >= 2
            && s.tail_line_no >= s.base_line_no;
        if !valid {
            return ScreenApplyOutcome::Rejected;
        }
        let current_rev = self.core.known_screen_rev();
        if (s.epoch, s.screen_rev) <= (self.core.epoch, current_rev) {
            return ScreenApplyOutcome::Stale(self.core.epoch, current_rev);
        }
        let (epoch_reset, _) = self.accept_epoch_and_floor(s.epoch, s.base_line_no, s.tail_line_no);
        let (dims, cur) = ((s.rows, s.cols), (s.cursor_row, s.cursor_col));
        self.core
            .set_canonical_screen(s.screen_rev, dims, cur, s.cursor_visible, &s.lines);
        if let Some(screen) = self.core.screen.as_mut() {
            screen.input_modes = s.input_modes;
        }
        let catch_up_from = self.has_log_gap().then_some(self.core.tail_line_no);
        ScreenApplyOutcome::Applied {
            epoch_reset,
            catch_up_from,
        }
    }

    pub fn prepend_scrollback_page(&mut self, p: &ScrollbackPageResponse) -> bool {
        let end_ok = p
            .start_line_no
            .checked_add(p.lines.len() as u64)
            .is_some_and(|end| self.core.base_line_no <= end);
        let ok = !p.lines.is_empty()
            && self.core.matches_panel(&p.node_id, &p.panel_id, p.epoch)
            && p.epoch == self.core.epoch
            && p.start_line_no >= p.base_line_no
            && p.start_line_no < self.core.base_line_no
            && end_ok;
        if ok {
            let (keep, ret) = (
                slice_skip(self.core.base_line_no, p.start_line_no, p.lines.len()),
                self.core.retention,
            );
            for clean in p.lines[..keep].iter().rev().map(|raw| sanitize_ansi_sgr_line(raw)) {
                let over = !self.core.lines.is_empty() && self.core.bytes.saturating_add(clean.len()) > ret.max_bytes;
                if self.core.lines.len() >= ret.max_lines || over {
                    break;
                }
                self.core.bytes = self.core.bytes.saturating_add(clean.len());
                self.core.lines.push_front(clean);
                self.core.base_line_no = self.core.base_line_no.saturating_sub(1);
            }
        }
        ok
    }

    fn has_log_gap(&self) -> bool {
        !self.pending_batches.is_empty() || self.core.tail_line_no < self.advertised_tail_line_no
    }

    fn accept_epoch_and_floor(&mut self, epoch: u64, floor: u64, advertised_tail: u64) -> (bool, usize) {
        let epoch_reset = epoch > self.core.epoch;
        if epoch_reset {
            self.core.reset_epoch(epoch);
            self.advertised_tail_line_no = 0;
            self.pending_batches.clear();
        }
        self.advertised_tail_line_no = self.advertised_tail_line_no.max(advertised_tail).max(floor);
        self.core.advance_floor_to(floor);
        (epoch_reset, self.drain_pending_batches())
    }

    fn buffer_future_batch(&mut self, start: u64, lines: Vec<String>) {
        let full = !self.pending_batches.contains_key(&start) && self.pending_batches.len() >= MAX_REORDER_BATCHES;
        if !lines.is_empty() && !full {
            let slot = self.pending_batches.entry(start).or_default();
            if lines.len() > slot.len() {
                *slot = lines;
            }
        }
    }

    fn drain_pending_batches(&mut self) -> usize {
        let mut appended = 0usize;
        while let Some((&s, _)) = self.pending_batches.first_key_value() {
            if s > self.core.tail_line_no {
                break;
            }
            let lines = self.pending_batches.remove(&s).unwrap_or_default();
            if let Some(end) = s.checked_add(lines.len() as u64)
                && end > self.core.tail_line_no
            {
                let skip = slice_skip(self.core.tail_line_no, s, lines.len());
                appended += self.core.append_clean(&lines[skip..]);
            }
        }
        appended
    }
}

fn slice_skip(upper: u64, lower: u64, max_len: usize) -> usize {
    let diff = upper.checked_sub(lower).and_then(|n| usize::try_from(n).ok());
    diff.unwrap_or(max_len).min(max_len)
}
