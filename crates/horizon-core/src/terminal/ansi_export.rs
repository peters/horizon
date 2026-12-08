use std::borrow::Cow;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use alacritty_terminal::event_loop::{EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions as _, Grid, Row};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::{Cell, Flags as F};
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, NamedColor as N};
use horizon_sync_protocol::{
    LineLogBatch, MAX_BATCH_ANSI_BYTES, MAX_BATCH_LINES, MAX_SYNC_LINE_BYTES, MAX_SYNC_SCROLLBACK_LINES,
    MAX_TERMINAL_COLS, MAX_TERMINAL_ROWS, ScreenSnapshot, osc8,
};

mod row;
mod wrapped_path;

use super::input_modes::input_modes_from_term_mode;
use super::{OutputWakeState, Terminal, TerminalEventProxy};
use row::ExportRow;

const STYLE_MASK: F = F::from_bits_retain(
    F::BOLD.bits() | F::DIM.bits() | F::ITALIC.bits() | F::UNDERLINE.bits() | F::INVERSE.bits() | F::STRIKEOUT.bits(),
);
const STYLES_A: [(F, &str); 3] = [(F::BOLD, ";1"), (F::DIM, ";2"), (F::ITALIC, ";3")];
const STYLES_B: [(F, &str); 3] = [(F::UNDERLINE, ";4"), (F::INVERSE, ";7"), (F::STRIKEOUT, ";9")];
const STD_A: [N; 4] = [N::Black, N::Red, N::Green, N::Yellow];
const STD_B: [N; 4] = [N::Blue, N::Magenta, N::Cyan, N::White];
const BRT_A: [N; 4] = [N::BrightBlack, N::BrightRed, N::BrightGreen, N::BrightYellow];
const BRT_B: [N; 4] = [N::BrightBlue, N::BrightMagenta, N::BrightCyan, N::BrightWhite];
const DIM_A: [N; 4] = [N::DimBlack, N::DimRed, N::DimGreen, N::DimYellow];
const DIM_B: [N; 4] = [N::DimBlue, N::DimMagenta, N::DimCyan, N::DimWhite];
const MAX_COMBINING_CHARS_PER_CELL: usize = 4;
const MAX_EXPORT_BATCHES_PER_STEP: usize = 4;
const SGR_RESET: &str = "\x1b[0m";

#[derive(Clone, Copy, PartialEq, Eq)]
struct CellStyle(Color, Color, F);

const DEFAULT_STYLE: CellStyle = CellStyle(Color::Named(N::Foreground), Color::Named(N::Background), F::empty());

type ScreenTuple = ((u32, u32), (u32, u32), bool, u32, Vec<String>);

#[derive(Clone, Debug, Default)]
pub(crate) struct GridScrollTracker {
    pub(crate) epoch: u64,
    pub(crate) epoch_floor: u64,
    pub(crate) base_line_no: u64,
    pub(crate) tail_line_no: u64,
    pub(crate) published_floor: u64,
    pub(crate) screen_rev: u64,
    pub(crate) prev_dims: (u32, u32),
    pub(crate) alt_screen: bool,
    prev_history_size: usize,
    anchor: Option<(usize, String)>,
    last_screen: Option<ScreenTuple>,
}

impl GridScrollTracker {
    pub(crate) fn history_lines(&self) -> u64 {
        self.prev_history_size as u64
    }

    fn bump_epoch(&mut self, dims: (u32, u32), hist: usize, anchor: Option<(usize, String)>) {
        self.epoch = self.epoch.max(self.epoch_floor).saturating_add(1).max(1);
        self.epoch_floor = self.epoch;
        (self.base_line_no, self.tail_line_no) = (0, hist as u64);
        (self.published_floor, self.screen_rev) = (0, 0);
        (self.prev_dims, self.prev_history_size, self.anchor, self.last_screen) = (dims, hist, anchor, None);
    }

    fn update_from_grid(&mut self, grid: &Grid<Cell>, alt_screen: bool) {
        self.alt_screen = alt_screen;
        let rows = u32::try_from(grid.screen_lines().clamp(1, MAX_TERMINAL_ROWS as usize)).unwrap_or(24);
        let cols = u32::try_from(grid.columns().clamp(2, MAX_TERMINAL_COLS as usize)).unwrap_or(80);
        let (dims, hist) = ((rows, cols), grid.history_size());
        if self.epoch == 0 || dims != self.prev_dims {
            let anchor = (!alt_screen).then(|| newest_history_anchor(grid)).flatten();
            self.bump_epoch(dims, if alt_screen { 0 } else { hist }, anchor);
            return;
        }
        if alt_screen {
            return;
        }
        if hist < self.prev_history_size {
            self.bump_epoch(dims, hist, newest_history_anchor(grid));
            return;
        }
        if hist > 0 {
            let scrolled = match &self.anchor {
                None => Some(hist),
                Some((tok, txt)) => find_anchor_distance(grid, hist, *tok, txt),
            };
            if let Some(delta) = scrolled {
                let step = delta.max(hist.saturating_sub(self.prev_history_size));
                self.tail_line_no = self.tail_line_no.saturating_add(step as u64);
                self.base_line_no = self.tail_line_no.saturating_sub(hist as u64);
            } else {
                self.base_line_no = self.tail_line_no.saturating_add(1);
                self.tail_line_no = self.base_line_no.saturating_add(hist as u64);
            }
            if scrolled != Some(0) || self.anchor.is_none() {
                self.anchor = newest_history_anchor(grid);
            }
        }
        self.prev_history_size = hist;
    }
}

/// Observer invoked with each byte slice and monotonic instant right after [`SyncTerminalHandle::write_input`]
/// enqueues bytes to the terminal PTY.
pub type SyncInputObserver = Arc<dyn Fn(&[u8], Instant) + Send + Sync>;

/// Cloneable, thread-safe handle to a live [`Terminal`] for off-UI-thread sync export and input.
#[derive(Clone)]
pub struct SyncTerminalHandle {
    term: Arc<FairMutex<Term<TerminalEventProxy>>>,
    pub(crate) output_wake: Arc<OutputWakeState>,
    sender: Option<Arc<Mutex<EventLoopSender>>>,
    shutdown_complete: Arc<AtomicBool>,
    work_owner: Option<Arc<crate::agent_work::WorkOwner>>,
    scrollback_limit: usize,
    input_observer: Option<SyncInputObserver>,
}

impl SyncTerminalHandle {
    #[must_use]
    pub fn with_input_observer(mut self, observer: SyncInputObserver) -> Self {
        self.input_observer = Some(observer);
        self
    }

    #[must_use]
    pub fn export_count(&self) -> u64 {
        self.output_wake.export_count()
    }

    pub(crate) fn scrollback_limit(&self) -> u32 {
        let clamped = self.scrollback_limit.clamp(1, MAX_SYNC_SCROLLBACK_LINES);
        u32::try_from(clamped).unwrap_or(u32::MAX)
    }

    pub(crate) fn is_live(&self) -> bool {
        !self.shutdown_complete.load(Ordering::Acquire)
    }

    pub(crate) fn write_input(&self, bytes: &[u8]) -> bool {
        if bytes.is_empty() || !self.is_live() {
            return false;
        }
        let Some(sender) = &self.sender else {
            return false;
        };
        if let Some(owner) = &self.work_owner {
            owner.note_input(bytes);
        }
        let guard = sender.lock().unwrap_or_else(PoisonError::into_inner);
        let ok = guard.send(Msg::Input(Cow::Owned(bytes.to_vec()))).is_ok();
        if ok && let Some(observer) = &self.input_observer {
            observer(bytes, Instant::now());
        }
        ok
    }

    pub(crate) fn refresh_tracker(&self, tracker: &mut GridScrollTracker) {
        let _ = sync_grid_locked(&self.term.lock(), tracker);
    }

    pub(crate) fn extract_conversation_snapshot(
        &self,
        tracker: &mut crate::ConversationScrollTracker,
    ) -> crate::GridSnapshot {
        let term = self.term.lock();
        crate::extract_grid_snapshot_from_term(&term, tracker)
    }

    /// Return whether `needle` occurs as a whole path token in this terminal's retained scrollback or
    /// live screen.
    ///
    /// Soft-wrapped terminal rows (`WRAPLINE`) are joined into logical lines so long paths in narrow
    /// terminals still match. Concealed cells are skipped.
    /// A path that a program wrapped itself, for example the text view of a coding agent, also
    /// matches when the grid shows its parts on 2 to 8 rows in sequence, see `ansi_export/wrapped_path.rs`.
    #[must_use]
    pub fn contains_output_text(&self, needle: &str) -> bool {
        if needle.is_empty() || needle.len() > horizon_sync_protocol::MAX_PANEL_FILE_PATH_BYTES {
            return false;
        }
        let term = self.term.lock();
        grid_contains_plain_text(term.grid(), needle) || wrapped_path::grid_contains_wrapped_path(term.grid(), needle)
    }

    #[cfg(test)]
    pub(crate) fn feed_test_bytes(&self, bytes: &[u8]) {
        let mut parser =
            alacritty_terminal::vte::ansi::Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::default();
        let mut term = self.term.lock();
        parser.advance(&mut *term, bytes);
    }

    pub(crate) fn export_step(
        &self,
        node_id: &str,
        panel_id: &str,
        tr: &mut GridScrollTracker,
        sent: (u64, u64, u64),
    ) -> (Vec<LineLogBatch>, u64, Option<ScreenSnapshot>) {
        self.output_wake.record_export();
        let (sent_epoch, sent_line_no, sent_screen_rev) = sent;
        let term = self.term.lock();
        let (alt, (dims, cur, vis, input_modes, lines)) = sync_grid_locked(&term, tr);
        let grid = term.grid();

        let have_from = if sent_epoch == tr.epoch { sent_line_no } else { 0 };
        if have_from < tr.base_line_no {
            tr.published_floor = tr.base_line_no;
        }
        let mut cursor = have_from.max(tr.base_line_no).min(tr.tail_line_no);
        let floor = tr.published_floor.min(cursor);

        let mut batches = Vec::new();
        while !alt && cursor < tr.tail_line_no && batches.len() < MAX_EXPORT_BATCHES_PER_STEP {
            let chunk = slice_history_batch(grid, tr.tail_line_no, cursor);
            if chunk.is_empty() {
                break;
            }
            let next_cur = cursor.saturating_add(chunk.len() as u64);
            batches.push(make_batch(node_id, panel_id, tr.epoch, floor, cursor, chunk));
            cursor = next_cur;
        }
        if batches.is_empty() && sent_epoch != tr.epoch {
            batches.push(make_batch(node_id, panel_id, tr.epoch, floor, cursor, Vec::new()));
        }

        let snap = (sent_epoch != tr.epoch || tr.screen_rev > sent_screen_rev).then(|| {
            let mut s = ScreenSnapshot::default();
            (s.node_id, s.panel_id, s.epoch, s.screen_rev) = (node_id.into(), panel_id.into(), tr.epoch, tr.screen_rev);
            (s.base_line_no, s.tail_line_no, s.rows, s.cols) = (floor, tr.tail_line_no, dims.0, dims.1);
            (s.cursor_row, s.cursor_col, s.cursor_visible, s.lines) = (cur.0, cur.1, vis, lines);
            s.input_modes = input_modes;
            s
        });
        (batches, cursor, snap)
    }
}

impl Terminal {
    #[must_use]
    pub fn sync_handle(&self) -> SyncTerminalHandle {
        SyncTerminalHandle {
            term: Arc::clone(&self.term),
            output_wake: Arc::clone(&self.output_wake),
            sender: self.event_sender.clone().map(|s| Arc::new(Mutex::new(s))),
            shutdown_complete: Arc::clone(&self.shutdown_complete),
            work_owner: self.work_owner.clone(),
            scrollback_limit: self.scrollback_limit,
            input_observer: None,
        }
    }
}

fn sync_grid_locked(term: &Term<TerminalEventProxy>, tr: &mut GridScrollTracker) -> (bool, ScreenTuple) {
    let alt = term.mode().contains(TermMode::ALT_SCREEN);
    tr.update_from_grid(term.grid(), alt);
    let screen = extract_screen_state(term);
    if tr.last_screen.as_ref() != Some(&screen) {
        tr.screen_rev = tr.screen_rev.saturating_add(1).max(1);
        tr.last_screen = Some(screen.clone());
    }
    (alt, screen)
}

fn make_batch(nid: &str, pid: &str, ep: u64, base: u64, start: u64, lines: Vec<String>) -> LineLogBatch {
    let mut b = LineLogBatch::default();
    (b.node_id, b.panel_id, b.epoch) = (nid.into(), pid.into(), ep);
    (b.base_line_no, b.start_line_no, b.lines) = (base, start, lines);
    b
}

fn clamped_cols(grid: &Grid<Cell>) -> usize {
    grid.columns().min(MAX_TERMINAL_COLS as usize)
}

const MAX_PLAIN_LOGICAL_LINE_BYTES: usize = 64 * 1024;

fn grid_contains_plain_text(grid: &Grid<Cell>, needle: &str) -> bool {
    let cols = clamped_cols(grid);
    if cols == 0 {
        return false;
    }
    let hist = grid.history_size().min(MAX_SYNC_SCROLLBACK_LINES);
    let screen = grid.screen_lines().min(MAX_TERMINAL_ROWS as usize);
    let mut logical = String::new();
    // The char just before `logical` when a cut removed the start of a long wrapped line.
    let mut before_logical: Option<char> = None;

    for offset in 0..hist.saturating_add(screen) {
        let line_idx = if offset < hist {
            let dist = hist - offset;
            Line(-(i32::try_from(dist).unwrap_or(i32::MAX)))
        } else {
            Line(i32::try_from(offset - hist).unwrap_or(i32::MAX))
        };
        let row = &grid[line_idx];
        let wrapped = row[Column(cols - 1)].flags.contains(F::WRAPLINE);
        append_plain_row(row, cols, wrapped, &mut logical);
        if !wrapped {
            if contains_path_token(&logical, needle, before_logical, true) {
                return true;
            }
            logical.clear();
            before_logical = None;
        } else if logical.len() >= MAX_PLAIN_LOGICAL_LINE_BYTES {
            if contains_path_token(&logical, needle, before_logical, false) {
                return true;
            }
            // Keep the bytes after the cut that a match touching the line end needs, and carry the
            // last removed char so a match at the new start still sees its real neighbour.
            let keep = needle.len().saturating_add(PATH_TOKEN_CONTEXT_BYTES);
            let drain_to = floor_char_boundary(&logical, logical.len().saturating_sub(keep));
            if drain_to > 0 {
                before_logical = logical[..drain_to].chars().next_back();
                logical.drain(..drain_to);
            }
        }
    }
    contains_path_token(&logical, needle, before_logical, true)
}

const PATH_TOKEN_CONTEXT_BYTES: usize = 8;

/// Return whether `needle` occurs in `line` as a whole path token.
///
/// A match must start at the line start, after whitespace, or after a quote, bracket, `=`, `,` or
/// `:`. It must end at the line end, before whitespace, a quote, a bracket, `,`, `:` or `;`, or before
/// one sentence mark (`.`, `!`, `?`) that the line end or whitespace follows. So a request cannot
/// name the suffix of a longer printed path or the prefix of a longer printed file name.
/// `before_line` is the char before `line` when `line` is the rest of a longer line, and `None`
/// at a real line start. When `line_complete` is false, more text can follow, and the line end is
/// not a boundary.
fn contains_path_token(line: &str, needle: &str, before_line: Option<char>, line_complete: bool) -> bool {
    // Search from every char start, so an overlapping occurrence is examined too.
    let mut from = 0;
    while let Some(found) = line.get(from..).and_then(|rest| rest.find(needle)) {
        let start = from + found;
        let before = line[..start].chars().next_back().or(before_line);
        let after = &line[start + needle.len()..];
        if before.is_none_or(is_path_start_boundary) && is_path_end_boundary(after, line_complete) {
            return true;
        }
        from = start + line[start..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

fn is_path_start_boundary(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '\'' | '"' | '`' | '(' | '[' | '{' | '<' | '=' | ',' | ':')
}

fn is_path_end_boundary(after: &str, line_complete: bool) -> bool {
    let mut chars = after.chars();
    match chars.next() {
        None => line_complete,
        Some(ch) if ch.is_whitespace() => true,
        Some('\'' | '"' | '`' | ')' | ']' | '}' | '>' | ',' | ':' | ';') => true,
        Some('.' | '!' | '?') => match chars.next() {
            None => line_complete,
            Some(next) => next.is_whitespace(),
        },
        Some(_) => false,
    }
}

fn append_plain_row(row: &Row<Cell>, cols: usize, wrapped: bool, out: &mut String) {
    let mut end = cols;
    if !wrapped {
        while end > 0 {
            let cell = &row[Column(end - 1)];
            if cell.c != ' ' || cell.zerowidth().is_some() {
                break;
            }
            end -= 1;
        }
    }
    for col in 0..end {
        let cell = &row[Column(col)];
        if cell.flags.intersects(F::WIDE_CHAR_SPACER | F::LEADING_WIDE_CHAR_SPACER) {
            continue;
        }
        let hidden = cell.flags.contains(F::HIDDEN) || cell.c < ' ' || cell.c.is_control();
        out.push(if hidden { ' ' } else { cell.c });
        if let Some(extra) = cell.zerowidth() {
            for &ch in extra.iter().take(MAX_COMBINING_CHARS_PER_CELL) {
                if !ch.is_control() {
                    out.push(ch);
                }
            }
        }
    }
}

fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

pub(crate) fn row_ptr_token(row: &Row<Cell>, cols: usize) -> usize {
    cols.checked_sub(1)
        .map_or(0, |_| std::ptr::from_ref(&row[Column(0)]) as usize)
}

fn newest_history_anchor(grid: &Grid<Cell>) -> Option<(usize, String)> {
    (grid.history_size() > 0).then(|| {
        let (cols, row, mut scratch) = (clamped_cols(grid), &grid[Line(-1)], String::with_capacity(32));
        (
            row_ptr_token(row, cols),
            format_grid_row(row, cols, &mut scratch).into_ansi(MAX_SYNC_LINE_BYTES),
        )
    })
}

fn find_anchor_distance(grid: &Grid<Cell>, hist: usize, ptr_tok: usize, prev_text: &str) -> Option<usize> {
    let (cols, mut scratch) = (clamped_cols(grid), String::with_capacity(32));
    for dist in 1..=hist {
        let row = &grid[Line(-(i32::try_from(dist).unwrap_or(i32::MAX)))];
        if row_ptr_token(row, cols) == ptr_tok
            && format_grid_row(row, cols, &mut scratch).into_ansi(MAX_SYNC_LINE_BYTES) == prev_text
        {
            return Some(dist - 1);
        }
    }
    None
}

fn slice_history_batch(grid: &Grid<Cell>, tail: u64, from: u64) -> Vec<String> {
    let (cols, hist) = (clamped_cols(grid), grid.history_size());
    let unread = tail.saturating_sub(from);
    let rem = usize::try_from(unread).unwrap_or(MAX_BATCH_LINES).min(MAX_BATCH_LINES);
    let (mut out, mut bytes, mut scratch) = (Vec::with_capacity(rem), 0usize, String::with_capacity(32));
    for offset in 0..rem {
        let Ok(dist) = usize::try_from(tail.saturating_sub(from.saturating_add(offset as u64))) else {
            break;
        };
        if dist == 0 || dist > hist {
            break;
        }
        let r_idx = Line(-(i32::try_from(dist).unwrap_or(i32::MAX)));
        let line = format_grid_row(&grid[r_idx], cols, &mut scratch).into_ansi(MAX_SYNC_LINE_BYTES);
        if !out.is_empty() && bytes.saturating_add(line.len()) > MAX_BATCH_ANSI_BYTES {
            break;
        }
        bytes = bytes.saturating_add(line.len());
        out.push(line);
    }
    out
}

fn extract_screen_state(term: &Term<TerminalEventProxy>) -> ScreenTuple {
    let grid = term.grid();
    let (scr_n, cols) = (grid.screen_lines().min(MAX_TERMINAL_ROWS as usize), clamped_cols(grid));
    let rows_u = u32::try_from(scr_n.max(1)).unwrap_or(24);
    let cols_u = u32::try_from(cols.max(2)).unwrap_or(80);
    let pt = grid.cursor.point;
    let cur_r = u32::try_from(pt.line.0.max(0)).unwrap_or(0).min(rows_u - 1);
    let cur_c = u32::try_from(pt.column.0).unwrap_or(0).min(cols_u);
    let (mut rows, mut bytes, mut scratch) = (Vec::with_capacity(scr_n), 0usize, String::with_capacity(32));
    for r in 0..scr_n {
        let line = format_grid_row(&grid[Line(i32::try_from(r).unwrap_or(i32::MAX))], cols, &mut scratch);
        if bytes + line.text.len() > MAX_BATCH_ANSI_BYTES {
            break;
        }
        bytes += line.text.len();
        rows.push(line);
    }
    while rows.last().is_some_and(|row| row.text.is_empty()) {
        rows.pop();
    }
    // Reserve all visible text and SGR before spending the snapshot budget on link targets.
    let mut spare = MAX_BATCH_ANSI_BYTES - bytes;
    let lines = rows
        .into_iter()
        .map(|row| {
            let text_len = row.text.len();
            let line = row.into_ansi(spare);
            spare -= line.len() - text_len;
            line
        })
        .collect();
    let vis = term.mode().contains(TermMode::SHOW_CURSOR);
    let input_modes = input_modes_from_term_mode(*term.mode());
    ((rows_u, cols_u), (cur_r, cur_c), vis, input_modes, lines)
}

fn format_grid_row(row: &Row<Cell>, cols: usize, scratch: &mut String) -> ExportRow {
    let mut end = cols;
    while end > 0 {
        let c = &row[Column(end - 1)];
        let styled = c.flags.intersects(F::INVERSE | F::UNDERLINE | F::STRIKEOUT);
        if c.c != ' '
            || c.zerowidth().is_some_and(|chars| !chars.is_empty())
            || c.bg != Color::Named(N::Background)
            || styled
            || (!c.flags.contains(F::HIDDEN)
                && c.hyperlink()
                    .is_some_and(|link| osc8::sanitize_uri(link.uri()).is_some()))
        {
            break;
        }
        end -= 1;
    }
    let budget = MAX_SYNC_LINE_BYTES.saturating_sub(SGR_RESET.len());
    let mut out = ExportRow::with_capacity(end.saturating_add(16).min(MAX_SYNC_LINE_BYTES));
    let mut cur_style = DEFAULT_STYLE;
    for col in 0..end {
        let cell = &row[Column(col)];
        if cell.flags.intersects(F::WIDE_CHAR_SPACER | F::LEADING_WIDE_CHAR_SPACER) {
            continue;
        }
        let next = CellStyle(cell.fg, cell.bg, cell.flags & STYLE_MASK);
        let hidden = cell.flags.contains(F::HIDDEN) || cell.c < ' ' || cell.c.is_control();
        let ch = if hidden { ' ' } else { cell.c };
        scratch.clear();
        if next != cur_style {
            emit_sgr(scratch, next);
        }
        if out.text.len() + scratch.len() + ch.len_utf8() > budget {
            break;
        }
        if !scratch.is_empty() {
            out.text.push_str(scratch);
            cur_style = next;
        }
        let start = out.text.len();
        out.text.push(ch);
        let zw = cell.zerowidth().unwrap_or(&[]);
        for &extra in zw.iter().take(MAX_COMBINING_CHARS_PER_CELL) {
            if !extra.is_control() && out.text.len().saturating_add(extra.len_utf8()) <= budget {
                out.text.push(extra);
            }
        }
        if !hidden && let Some(link) = cell.hyperlink() {
            out.record_link(start, link);
        }
    }
    if cur_style != DEFAULT_STYLE {
        out.text.push_str(SGR_RESET);
    }
    out
}

fn emit_sgr(out: &mut String, style: CellStyle) {
    if style == DEFAULT_STYLE {
        out.push_str(SGR_RESET);
        return;
    }
    out.push_str("\x1b[0");
    for (flag, code) in STYLES_A.into_iter().chain(STYLES_B) {
        if style.2.contains(flag) {
            out.push_str(code);
        }
    }
    emit_color(out, style.0, true);
    emit_color(out, style.1, false);
    out.push('m');
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NamedColorClass {
    Standard(u8),
    Bright(u8),
    Dim(u8),
    DimForeground,
    Default,
}

fn classify_named_color(named: N) -> NamedColorClass {
    if named == N::DimForeground {
        return NamedColorClass::DimForeground;
    }
    if let Some(i) = STD_A.into_iter().chain(STD_B).position(|c| c == named) {
        return NamedColorClass::Standard(u8::try_from(i).unwrap_or(0));
    }
    if let Some(i) = BRT_A.into_iter().chain(BRT_B).position(|c| c == named) {
        return NamedColorClass::Bright(u8::try_from(i).unwrap_or(0));
    }
    if let Some(i) = DIM_A.into_iter().chain(DIM_B).position(|c| c == named) {
        return NamedColorClass::Dim(u8::try_from(i).unwrap_or(0));
    }
    NamedColorClass::Default
}

/// Map `alacritty_terminal` cell flags to [`horizon_conversation::reader::CellAttributes`]
/// using the same `STYLE_MASK` set as ANSI sync export.
pub(crate) fn map_cell_attributes(flags: F) -> horizon_conversation::reader::CellAttributes {
    use horizon_conversation::reader::CellAttributes;
    let masked = flags & STYLE_MASK;
    let mut attrs = CellAttributes::NONE;
    if masked.contains(F::BOLD) {
        attrs.insert(CellAttributes::BOLD);
    }
    if masked.contains(F::DIM) {
        attrs.insert(CellAttributes::DIM);
    }
    if masked.contains(F::ITALIC) {
        attrs.insert(CellAttributes::ITALIC);
    }
    if masked.contains(F::UNDERLINE) {
        attrs.insert(CellAttributes::UNDERLINE);
    }
    if masked.contains(F::INVERSE) {
        attrs.insert(CellAttributes::INVERSE);
    }
    if masked.contains(F::STRIKEOUT) {
        attrs.insert(CellAttributes::STRIKETHROUGH);
    }
    attrs
}

/// Map an `alacritty_terminal` color to [`horizon_conversation::reader::TerminalColor`],
/// returning `(color, sets_dim)` using the same palette rules as ANSI sync export.
pub(crate) fn map_cell_color(color: Color, is_fg: bool) -> (horizon_conversation::reader::TerminalColor, bool) {
    use horizon_conversation::reader::TerminalColor;
    let default_color = if is_fg {
        TerminalColor::DefaultForeground
    } else {
        TerminalColor::DefaultBackground
    };
    match color {
        Color::Spec(rgb) => (TerminalColor::Rgb(rgb.r, rgb.g, rgb.b), false),
        Color::Indexed(idx) => (TerminalColor::Ansi(idx), false),
        Color::Named(named) => match classify_named_color(named) {
            NamedColorClass::Standard(i) => (TerminalColor::Ansi(i), false),
            NamedColorClass::Bright(i) => (TerminalColor::Ansi(i + 8), false),
            NamedColorClass::Dim(i) => (TerminalColor::Ansi(i), is_fg),
            NamedColorClass::DimForeground => (default_color, is_fg),
            NamedColorClass::Default => (default_color, false),
        },
    }
}

/// Whether `cell` is an unstyled trailing space that carries no visible text,
/// background, underline/inverse/strikeout style, or hyperlink.
pub(crate) fn is_trailing_blank_cell(cell: &Cell) -> bool {
    let styled = cell.flags.intersects(F::INVERSE | F::UNDERLINE | F::STRIKEOUT);
    cell.c == ' '
        && cell.zerowidth().is_none_or(<[char]>::is_empty)
        && cell.bg == Color::Named(N::Background)
        && !styled
        && (cell.flags.contains(F::HIDDEN) || cell.hyperlink().is_none())
}

fn emit_color(out: &mut String, color: Color, is_fg: bool) {
    let (pfx, base_code, bright_code) = if is_fg { (38, 30, 90) } else { (48, 40, 100) };
    match color {
        Color::Spec(rgb) => _ = write!(out, ";{pfx};2;{};{};{}", rgb.r, rgb.g, rgb.b),
        Color::Indexed(idx) => _ = write!(out, ";{pfx};5;{idx}"),
        Color::Named(named) => match classify_named_color(named) {
            NamedColorClass::DimForeground if is_fg => out.push_str(";2;39"),
            NamedColorClass::Standard(i) => {
                let _ = write!(out, ";{}", base_code + usize::from(i));
            }
            NamedColorClass::Bright(i) => {
                let _ = write!(out, ";{}", bright_code + usize::from(i));
            }
            NamedColorClass::Dim(i) => {
                let _ = write!(out, "{};{}", if is_fg { ";2" } else { "" }, base_code + usize::from(i));
            }
            NamedColorClass::DimForeground | NamedColorClass::Default => {}
        },
    }
}

#[cfg(test)]
mod tests;
