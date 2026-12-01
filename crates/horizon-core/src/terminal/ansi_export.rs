use std::borrow::Cow;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use alacritty_terminal::event_loop::{EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions as _, Grid, Row};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::{Cell, Flags as F};
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, NamedColor as N};
use horizon_sync_protocol::{
    LineLogBatch, MAX_BATCH_ANSI_BYTES, MAX_BATCH_LINES, MAX_SYNC_LINE_BYTES, MAX_TERMINAL_COLS, MAX_TERMINAL_ROWS,
    ScreenSnapshot,
};

use super::{OutputWakeState, Terminal, TerminalEventProxy};

const STYLE_MASK: F = F::from_bits_retain(
    F::BOLD.bits() | F::DIM.bits() | F::ITALIC.bits() | F::UNDERLINE.bits() | F::INVERSE.bits() | F::STRIKEOUT.bits(),
);
const STYLE_CODES: [(F, &str); 6] = [
    (F::BOLD, ";1"),
    (F::DIM, ";2"),
    (F::ITALIC, ";3"),
    (F::UNDERLINE, ";4"),
    (F::INVERSE, ";7"),
    (F::STRIKEOUT, ";9"),
];
const NAMED_8: [(N, N, N); 8] = [
    (N::Black, N::BrightBlack, N::DimBlack),
    (N::Red, N::BrightRed, N::DimRed),
    (N::Green, N::BrightGreen, N::DimGreen),
    (N::Yellow, N::BrightYellow, N::DimYellow),
    (N::Blue, N::BrightBlue, N::DimBlue),
    (N::Magenta, N::BrightMagenta, N::DimMagenta),
    (N::Cyan, N::BrightCyan, N::DimCyan),
    (N::White, N::BrightWhite, N::DimWhite),
];
const MAX_COMBINING_CHARS_PER_CELL: usize = 4;
const MAX_EXPORT_BATCHES_PER_STEP: usize = 4;
const SGR_RESET: &str = "\x1b[0m";

#[derive(Clone, Copy, PartialEq, Eq)]
struct CellStyle(Color, Color, F);

const DEFAULT_STYLE: CellStyle = CellStyle(Color::Named(N::Foreground), Color::Named(N::Background), F::empty());

type ScreenTuple = ((u32, u32), (u32, u32), bool, Vec<String>);

#[derive(Clone, Debug, Default)]
pub(crate) struct GridScrollTracker {
    pub(crate) epoch: u64,
    pub(crate) base_line_no: u64,
    pub(crate) tail_line_no: u64,
    pub(crate) published_floor: u64,
    pub(crate) screen_rev: u64,
    pub(crate) prev_dims: (u32, u32),
    prev_history_size: usize,
    anchor: Option<(usize, String)>,
    last_screen: Option<ScreenTuple>,
}

impl GridScrollTracker {
    fn bump_epoch(&mut self, dims: (u32, u32), hist: usize, anchor: Option<(usize, String)>) {
        self.epoch = self.epoch.saturating_add(1).max(1);
        (self.base_line_no, self.tail_line_no) = (0, hist as u64);
        (self.published_floor, self.screen_rev) = (0, 0);
        (self.prev_dims, self.prev_history_size, self.anchor, self.last_screen) = (dims, hist, anchor, None);
    }

    fn update_from_grid(&mut self, grid: &Grid<Cell>, alt_screen: bool) {
        let r_clamped = grid.screen_lines().clamp(1, MAX_TERMINAL_ROWS as usize);
        let c_clamped = grid.columns().clamp(2, MAX_TERMINAL_COLS as usize);
        let dims = (
            u32::try_from(r_clamped).unwrap_or(24),
            u32::try_from(c_clamped).unwrap_or(80),
        );
        let hist = grid.history_size();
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

/// Cloneable, thread-safe handle to a live [`Terminal`] for off-UI-thread sync export and input.
#[derive(Clone)]
pub struct SyncTerminalHandle {
    term: Arc<FairMutex<Term<TerminalEventProxy>>>,
    output_wake: Arc<OutputWakeState>,
    sender: Arc<Mutex<EventLoopSender>>,
    shutdown_complete: Arc<AtomicBool>,
    work_owner: Option<Arc<crate::agent_work::WorkOwner>>,
}

impl SyncTerminalHandle {
    pub(crate) fn output_generation(&self) -> u64 {
        self.output_wake.generation()
    }

    pub(crate) fn is_live(&self) -> bool {
        !self.shutdown_complete.load(Ordering::Acquire)
    }

    pub(crate) fn write_input(&self, bytes: &[u8]) -> bool {
        if bytes.is_empty() || !self.is_live() {
            return false;
        }
        if let Some(owner) = &self.work_owner {
            owner.note_input(bytes);
        }
        let guard = self.sender.lock().unwrap_or_else(PoisonError::into_inner);
        guard.send(Msg::Input(Cow::Owned(bytes.to_vec()))).is_ok()
    }

    pub(crate) fn refresh_tracker(&self, tracker: &mut GridScrollTracker) {
        let _ = sync_grid_locked(&self.term.lock(), tracker);
    }

    pub(crate) fn export_step(
        &self,
        node_id: &str,
        panel_id: &str,
        tr: &mut GridScrollTracker,
        sent: (u64, u64, u64),
    ) -> (Vec<LineLogBatch>, u64, Option<ScreenSnapshot>) {
        let (sent_epoch, sent_line_no, sent_screen_rev) = sent;
        let term = self.term.lock();
        let (alt, (dims, cur, vis, lines)) = sync_grid_locked(&term, tr);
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

        let need_scr = sent_epoch != tr.epoch || tr.screen_rev > sent_screen_rev;
        let snap = need_scr.then(|| ScreenSnapshot {
            node_id: node_id.into(),
            panel_id: panel_id.into(),
            epoch: tr.epoch,
            screen_rev: tr.screen_rev,
            base_line_no: floor,
            tail_line_no: tr.tail_line_no,
            rows: dims.0,
            cols: dims.1,
            cursor_row: cur.0,
            cursor_col: cur.1,
            cursor_visible: vis,
            lines,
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
            sender: Arc::new(Mutex::new(self.event_sender.clone())),
            shutdown_complete: Arc::clone(&self.shutdown_complete),
            work_owner: self.work_owner.clone(),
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

fn make_batch(nid: &str, pid: &str, epoch: u64, base: u64, start: u64, lines: Vec<String>) -> LineLogBatch {
    LineLogBatch {
        node_id: nid.into(),
        panel_id: pid.into(),
        epoch,
        base_line_no: base,
        start_line_no: start,
        lines,
    }
}

fn clamped_cols(grid: &Grid<Cell>) -> usize {
    grid.columns().min(MAX_TERMINAL_COLS as usize)
}

fn row_ptr_token(row: &Row<Cell>, cols: usize) -> usize {
    cols.checked_sub(1)
        .map_or(0, |_| std::ptr::from_ref(&row[Column(0)]) as usize)
}

fn newest_history_anchor(grid: &Grid<Cell>) -> Option<(usize, String)> {
    (grid.history_size() > 0).then(|| {
        let (cols, row, mut scratch) = (clamped_cols(grid), &grid[Line(-1)], String::with_capacity(32));
        (row_ptr_token(row, cols), format_grid_row(row, cols, &mut scratch))
    })
}

fn find_anchor_distance(grid: &Grid<Cell>, hist: usize, ptr_tok: usize, prev_text: &str) -> Option<usize> {
    let (cols, mut scratch) = (clamped_cols(grid), String::with_capacity(32));
    for dist in 1..=hist {
        let row = &grid[Line(-(i32::try_from(dist).unwrap_or(i32::MAX)))];
        if row_ptr_token(row, cols) == ptr_tok && format_grid_row(row, cols, &mut scratch) == prev_text {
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
        let row = &grid[Line(-(i32::try_from(dist).unwrap_or(i32::MAX)))];
        let line = format_grid_row(row, cols, &mut scratch);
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
    let (mut lines, mut bytes, mut scratch) = (Vec::with_capacity(scr_n), 0usize, String::with_capacity(32));
    for r in 0..scr_n {
        let line = format_grid_row(&grid[Line(i32::try_from(r).unwrap_or(i32::MAX))], cols, &mut scratch);
        if bytes.saturating_add(line.len()) > MAX_BATCH_ANSI_BYTES {
            break;
        }
        bytes = bytes.saturating_add(line.len());
        lines.push(line);
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let vis = term.mode().contains(TermMode::SHOW_CURSOR);
    ((rows_u, cols_u), (cur_r, cur_c), vis, lines)
}

fn format_grid_row(row: &Row<Cell>, cols: usize, scratch: &mut String) -> String {
    let mut end = cols;
    while end > 0 {
        let c = &row[Column(end - 1)];
        let styled = c.flags.intersects(F::INVERSE | F::UNDERLINE | F::STRIKEOUT);
        if c.c != ' ' || c.zerowidth().is_some() || c.bg != Color::Named(N::Background) || styled {
            break;
        }
        end -= 1;
    }
    let budget = MAX_SYNC_LINE_BYTES.saturating_sub(SGR_RESET.len());
    let mut out = String::with_capacity(end.saturating_add(16).min(MAX_SYNC_LINE_BYTES));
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
        if out.len().saturating_add(scratch.len()).saturating_add(ch.len_utf8()) > budget {
            break;
        }
        if !scratch.is_empty() {
            out.push_str(scratch);
            cur_style = next;
        }
        out.push(ch);
        if let Some(zw) = cell.zerowidth() {
            for &extra in zw.iter().take(MAX_COMBINING_CHARS_PER_CELL) {
                if !extra.is_control() && out.len().saturating_add(extra.len_utf8()) <= budget {
                    out.push(extra);
                }
            }
        }
    }
    if cur_style != DEFAULT_STYLE {
        out.push_str(SGR_RESET);
    }
    out
}

fn emit_sgr(out: &mut String, style: CellStyle) {
    if style == DEFAULT_STYLE {
        out.push_str(SGR_RESET);
        return;
    }
    out.push_str("\x1b[0");
    for (flag, code) in STYLE_CODES {
        if style.2.contains(flag) {
            out.push_str(code);
        }
    }
    emit_color(out, style.0, true);
    emit_color(out, style.1, false);
    out.push('m');
}

fn emit_color(out: &mut String, color: Color, is_fg: bool) {
    let (pfx, base_code, bright_code) = if is_fg { (38, 30, 90) } else { (48, 40, 100) };
    match color {
        Color::Spec(rgb) => {
            let _ = write!(out, ";{pfx};2;{};{};{}", rgb.r, rgb.g, rgb.b);
        }
        Color::Indexed(idx) => {
            let _ = write!(out, ";{pfx};5;{idx}");
        }
        Color::Named(N::DimForeground) if is_fg => out.push_str(";2;39"),
        Color::Named(named) => {
            if let Some(i) = NAMED_8.iter().position(|t| t.0 == named) {
                let _ = write!(out, ";{}", base_code + i);
            } else if let Some(i) = NAMED_8.iter().position(|t| t.1 == named) {
                let _ = write!(out, ";{}", bright_code + i);
            } else if let Some(i) = NAMED_8.iter().position(|t| t.2 == named) {
                let _ = write!(out, "{};{}", if is_fg { ";2" } else { "" }, base_code + i);
            }
        }
    }
}
