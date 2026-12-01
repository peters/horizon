use std::fmt::Write as _;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{self, Term};
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use horizon_sync_protocol::{MAX_SYNC_LINE_BYTES, MAX_SYNC_PANEL_ANSI_BYTES, MAX_SYNC_SCROLLBACK_LINES};

use super::{OutputWakeState, Terminal, TerminalDimensions, TerminalEventProxy, replay_terminal_bytes};

/// Cloneable handle to a terminal's grid and wake generation so `horizon-sync-host`
/// can export ANSI SGR lines and inspect tail prompts on its worker thread.
#[derive(Clone)]
pub(crate) struct SyncTermHandle {
    term: Arc<FairMutex<Term<TerminalEventProxy>>>,
    output_wake: Arc<OutputWakeState>,
}

impl SyncTermHandle {
    #[must_use]
    pub(crate) fn output_generation(&self) -> u64 {
        self.output_wake.generation()
    }

    #[must_use]
    pub(crate) fn ansi_styled_lines(&self, max_lines: usize) -> (Vec<String>, usize) {
        let guard = self.term.lock();
        extract_ansi_styled_lines(&guard, max_lines.min(MAX_SYNC_SCROLLBACK_LINES))
    }

    #[must_use]
    pub(crate) fn has_unanswered_tail_prompt(&self) -> bool {
        let guard = self.term.lock();
        grid_has_unanswered_tail_prompt(&guard)
    }
}

/// Pre-parsed mirror terminal grid built and updated on `horizon-sync-client`'s
/// worker thread so the UI thread never sanitizes or VT-parses scrollback buffers.
#[derive(Clone)]
pub(crate) struct PreparedSyncedGrid {
    pub(super) term: Arc<FairMutex<Term<TerminalEventProxy>>>,
    pub(super) rows: u16,
    pub(super) cols: u16,
}

impl PreparedSyncedGrid {
    #[must_use]
    pub(crate) fn build_from_sanitized(rows: u16, cols: u16, sanitized_lines: &[String]) -> Self {
        let rows = rows.max(24);
        let cols = cols.max(80);
        let scrollback_limit = crate::panel::PANEL_SCROLLBACK_LIMIT;
        let dimensions = TerminalDimensions::new(rows, cols);
        let terminal_config = term::Config {
            scrolling_history: scrollback_limit,
            kitty_keyboard: false,
            ..term::Config::default()
        };
        let (event_tx, event_rx) = mpsc::channel();
        let output_wake = Arc::new(OutputWakeState::default());
        let term_proxy = TerminalEventProxy::exit_only(event_tx, output_wake);
        let term = Arc::new(FairMutex::new(Term::new(terminal_config, &dimensions, term_proxy)));
        if !sanitized_lines.is_empty() {
            let payload = format_sanitized_full_payload(sanitized_lines);
            replay_terminal_bytes(&term, &payload);
            let _ = super::drain_replay_events(&event_rx);
        }
        Self { term, rows, cols }
    }

    pub(crate) fn append_sanitized_lines(&self, appended: &[String]) {
        if appended.is_empty() {
            return;
        }
        let capacity: usize = appended.iter().map(|s| s.len().saturating_add(6)).sum();
        let mut payload = Vec::with_capacity(capacity.saturating_add(24));
        payload.extend_from_slice(b"\x1b[?7l");
        for line in appended {
            payload.extend_from_slice(b"\x1b[0m\r\n");
            payload.extend_from_slice(line.as_bytes());
        }
        payload.extend_from_slice(b"\x1b[0m\x1b[?7h");
        replay_terminal_bytes(&self.term, &payload);
    }
}

pub(super) fn format_sanitized_full_payload(sanitized: &[String]) -> Vec<u8> {
    let capacity: usize = sanitized.iter().map(|s| s.len().saturating_add(6)).sum();
    let mut payload = Vec::with_capacity(capacity.saturating_add(32));
    payload.extend_from_slice(b"\x1b[?1049l\x1b[0m\x1b[?7l\x1b[2J\x1b[3J\x1b[H");
    for (idx, line) in sanitized.iter().enumerate() {
        if idx > 0 {
            payload.extend_from_slice(b"\x1b[0m\r\n");
        }
        payload.extend_from_slice(line.as_bytes());
    }
    payload.extend_from_slice(b"\x1b[0m\x1b[?7h");
    payload
}

fn grid_has_unanswered_tail_prompt(term: &Term<TerminalEventProxy>) -> bool {
    let grid = term.grid();
    let cols = grid.columns();
    let screen_lines = grid.screen_lines();
    for offset in 0..screen_lines {
        let row_idx = screen_lines - 1 - offset;
        let row = &grid[Line(i32::try_from(row_idx).unwrap_or(0))];
        let effective = rightmost_visible_col(row, cols);
        if effective == 0 {
            continue;
        }
        let mut text = String::with_capacity(effective);
        for col in 0..effective {
            let cell = &row[Column(col)];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            if !cell.flags.contains(Flags::HIDDEN) && cell.c >= ' ' && !cell.c.is_control() {
                text.push(cell.c);
            } else {
                text.push(' ');
            }
        }
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        return lower.ends_with("[y/n]")
            || lower.ends_with("[y/n]:")
            || lower.ends_with("(y/n)")
            || lower.ends_with("(y/n):")
            || lower.ends_with("allow?")
            || lower.contains("do you want to");
    }
    false
}

const STYLE_MASK: Flags = Flags::from_bits_retain(
    Flags::BOLD.bits()
        | Flags::DIM.bits()
        | Flags::ITALIC.bits()
        | Flags::UNDERLINE.bits()
        | Flags::INVERSE.bits()
        | Flags::STRIKEOUT.bits(),
);

pub(crate) const MAX_REPLAY_TAIL_BYTES: u64 = 4 * 1024 * 1024;
pub(crate) const MAX_REPLAY_FILES: usize = 16;
const MAX_COMBINING_CHARS_PER_CELL: usize = 4;
const SGR_RESET: &str = "\x1b[0m";

#[derive(Clone, Copy, PartialEq, Eq)]
struct CellStyle {
    fg: Color,
    bg: Color,
    flags: Flags,
}

impl Default for CellStyle {
    fn default() -> Self {
        Self {
            fg: Color::Named(NamedColor::Foreground),
            bg: Color::Named(NamedColor::Background),
            flags: Flags::empty(),
        }
    }
}

impl CellStyle {
    fn from_cell(cell: &Cell) -> Self {
        Self {
            fg: cell.fg,
            bg: cell.bg,
            flags: cell.flags & STYLE_MASK,
        }
    }

    fn is_default(self) -> bool {
        self == Self::default()
    }
}

impl Terminal {
    /// Return a lightweight handle for background sync workers without locking `Term`.
    #[must_use]
    pub(crate) fn sync_term_handle(&self) -> SyncTermHandle {
        SyncTermHandle {
            term: Arc::clone(&self.term),
            output_wake: Arc::clone(&self.output_wake),
        }
    }

    /// Extract bounded scrollback + visible screen rows with compact ANSI SGR colors and
    /// attributes so mirrored terminals reproduce TUI layouts, box borders, and colors.
    #[must_use]
    pub fn ansi_styled_lines(&self, max_lines: usize) -> (Vec<String>, usize) {
        let term = self.term.lock();
        extract_ansi_styled_lines(&term, max_lines.min(MAX_SYNC_SCROLLBACK_LINES))
    }
}

/// Replay up to [`MAX_REPLAY_FILES`] raw PTY capture files (up to [`MAX_REPLAY_TAIL_BYTES`] each)
/// through a real `alacritty_terminal` grid of `(rows, cols)` and return bounded ANSI-styled lines.
#[must_use]
pub fn replay_files_to_ansi_lines(rows: u16, cols: u16, max_lines: usize, files: &[PathBuf]) -> Vec<String> {
    let capped_lines = max_lines.min(MAX_SYNC_SCROLLBACK_LINES);
    let (event_tx, event_rx) = mpsc::channel();
    let dimensions = TerminalDimensions::new(rows.max(1), cols.max(2));
    let config = term::Config {
        scrolling_history: capped_lines,
        kitty_keyboard: true,
        ..term::Config::default()
    };
    let term = Arc::new(FairMutex::new(Term::new(
        config,
        &dimensions,
        TerminalEventProxy::exit_only(event_tx, Arc::default()),
    )));

    let mut scratch = Vec::new();
    for path in files.iter().take(MAX_REPLAY_FILES) {
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            continue;
        }
        let Ok(mut file) = std::fs::File::open(path) else {
            continue;
        };
        if meta.len() > MAX_REPLAY_TAIL_BYTES {
            let tail_offset = i64::try_from(MAX_REPLAY_TAIL_BYTES).unwrap_or(0);
            let _ = file.seek(SeekFrom::End(-tail_offset));
        }
        scratch.clear();
        let max_read = usize::try_from(MAX_REPLAY_TAIL_BYTES).unwrap_or(4 * 1024 * 1024);
        if file
            .by_ref()
            .take(MAX_REPLAY_TAIL_BYTES)
            .read_to_end(&mut scratch)
            .is_ok()
            && scratch.len() <= max_read
            && !scratch.is_empty()
        {
            replay_terminal_bytes(&term, &scratch);
            let _ = super::drain_replay_events(&event_rx);
        }
    }

    let guard = term.lock();
    extract_ansi_styled_lines(&guard, capped_lines).0
}

fn extract_ansi_styled_lines(term: &Term<TerminalEventProxy>, max_lines: usize) -> (Vec<String>, usize) {
    let grid = term.grid();
    let cols = grid.columns();
    let total = grid.total_lines().min(max_lines).min(MAX_SYNC_SCROLLBACK_LINES);
    let screen_lines = grid.screen_lines();
    let history_offset = total.saturating_sub(screen_lines);
    let line_budget = MAX_SYNC_LINE_BYTES.saturating_sub(SGR_RESET.len());

    let mut lines: Vec<String> = Vec::with_capacity(total);
    let mut style_scratch = String::with_capacity(32);

    for raw_line_idx in 0..total {
        let line_idx = if raw_line_idx < history_offset {
            let neg = i32::try_from(history_offset - raw_line_idx).unwrap_or(i32::MAX);
            Line(neg.saturating_neg())
        } else {
            Line(i32::try_from(raw_line_idx - history_offset).unwrap_or(i32::MAX))
        };

        let row = &grid[line_idx];
        let effective_cols = rightmost_visible_col(row, cols);
        let mut out = String::with_capacity(effective_cols.saturating_add(16).min(MAX_SYNC_LINE_BYTES));
        let mut cur_style = CellStyle::default();

        for col in 0..effective_cols {
            let cell = &row[Column(col)];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            let next_style = CellStyle::from_cell(cell);
            let ch = if cell.flags.contains(Flags::HIDDEN) || cell.c < ' ' || cell.c.is_control() {
                ' '
            } else {
                cell.c
            };

            style_scratch.clear();
            if next_style != cur_style {
                emit_sgr(&mut style_scratch, next_style);
            }
            if out
                .len()
                .saturating_add(style_scratch.len())
                .saturating_add(ch.len_utf8())
                > line_budget
            {
                break;
            }
            if !style_scratch.is_empty() {
                out.push_str(&style_scratch);
                cur_style = next_style;
            }
            out.push(ch);
            if let Some(zw) = cell.zerowidth() {
                for extra in zw.iter().take(MAX_COMBINING_CHARS_PER_CELL) {
                    if !extra.is_control() && out.len().saturating_add(extra.len_utf8()) <= line_budget {
                        out.push(*extra);
                    }
                }
            }
        }
        if !cur_style.is_default() {
            out.push_str(SGR_RESET);
        }
        lines.push(out);
    }

    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }

    // Enforce total panel byte cap by dropping oldest scrollback lines if needed.
    let mut total_bytes: usize = lines.iter().map(String::len).sum();
    if total_bytes > MAX_SYNC_PANEL_ANSI_BYTES {
        let mut drop_count = 0;
        for line in &lines {
            if total_bytes <= MAX_SYNC_PANEL_ANSI_BYTES {
                break;
            }
            total_bytes = total_bytes.saturating_sub(line.len());
            drop_count += 1;
        }
        lines.drain(0..drop_count);
    }

    (lines, total)
}

fn rightmost_visible_col(row: &alacritty_terminal::grid::Row<Cell>, cols: usize) -> usize {
    let mut end = cols;
    while end > 0 {
        let cell = &row[Column(end - 1)];
        let is_blank_default = cell.c == ' '
            && cell.zerowidth().is_none()
            && cell.bg == Color::Named(NamedColor::Background)
            && !cell
                .flags
                .intersects(Flags::INVERSE | Flags::UNDERLINE | Flags::STRIKEOUT);
        if !is_blank_default {
            break;
        }
        end -= 1;
    }
    end
}

fn emit_sgr(out: &mut String, style: CellStyle) {
    if style.is_default() {
        out.push_str(SGR_RESET);
        return;
    }
    out.push_str("\x1b[0");
    if style.flags.contains(Flags::BOLD) {
        out.push_str(";1");
    }
    if style.flags.contains(Flags::DIM) {
        out.push_str(";2");
    }
    if style.flags.contains(Flags::ITALIC) {
        out.push_str(";3");
    }
    if style.flags.contains(Flags::UNDERLINE) {
        out.push_str(";4");
    }
    if style.flags.contains(Flags::INVERSE) {
        out.push_str(";7");
    }
    if style.flags.contains(Flags::STRIKEOUT) {
        out.push_str(";9");
    }
    emit_fg_color(out, style.fg);
    emit_bg_color(out, style.bg);
    out.push('m');
}

fn emit_fg_color(out: &mut String, color: Color) {
    match color {
        Color::Spec(rgb) => {
            let _ = write!(out, ";38;2;{};{};{}", rgb.r, rgb.g, rgb.b);
        }
        Color::Indexed(idx) => {
            let _ = write!(out, ";38;5;{idx}");
        }
        Color::Named(named) => match named {
            NamedColor::Black => out.push_str(";30"),
            NamedColor::Red => out.push_str(";31"),
            NamedColor::Green => out.push_str(";32"),
            NamedColor::Yellow => out.push_str(";33"),
            NamedColor::Blue => out.push_str(";34"),
            NamedColor::Magenta => out.push_str(";35"),
            NamedColor::Cyan => out.push_str(";36"),
            NamedColor::White => out.push_str(";37"),
            NamedColor::BrightBlack => out.push_str(";90"),
            NamedColor::BrightRed => out.push_str(";91"),
            NamedColor::BrightGreen => out.push_str(";92"),
            NamedColor::BrightYellow => out.push_str(";93"),
            NamedColor::BrightBlue => out.push_str(";94"),
            NamedColor::BrightMagenta => out.push_str(";95"),
            NamedColor::BrightCyan => out.push_str(";96"),
            NamedColor::BrightWhite => out.push_str(";97"),
            NamedColor::DimBlack => out.push_str(";2;30"),
            NamedColor::DimRed => out.push_str(";2;31"),
            NamedColor::DimGreen => out.push_str(";2;32"),
            NamedColor::DimYellow => out.push_str(";2;33"),
            NamedColor::DimBlue => out.push_str(";2;34"),
            NamedColor::DimMagenta => out.push_str(";2;35"),
            NamedColor::DimCyan => out.push_str(";2;36"),
            NamedColor::DimWhite => out.push_str(";2;37"),
            NamedColor::DimForeground => out.push_str(";2;39"),
            NamedColor::Foreground | NamedColor::BrightForeground | NamedColor::Background | NamedColor::Cursor => {}
        },
    }
}

fn emit_bg_color(out: &mut String, color: Color) {
    match color {
        Color::Spec(rgb) => {
            let _ = write!(out, ";48;2;{};{};{}", rgb.r, rgb.g, rgb.b);
        }
        Color::Indexed(idx) => {
            let _ = write!(out, ";48;5;{idx}");
        }
        Color::Named(named) => match named {
            NamedColor::Black | NamedColor::DimBlack => out.push_str(";40"),
            NamedColor::Red | NamedColor::DimRed => out.push_str(";41"),
            NamedColor::Green | NamedColor::DimGreen => out.push_str(";42"),
            NamedColor::Yellow | NamedColor::DimYellow => out.push_str(";43"),
            NamedColor::Blue | NamedColor::DimBlue => out.push_str(";44"),
            NamedColor::Magenta | NamedColor::DimMagenta => out.push_str(";45"),
            NamedColor::Cyan | NamedColor::DimCyan => out.push_str(";46"),
            NamedColor::White | NamedColor::DimWhite => out.push_str(";47"),
            NamedColor::BrightBlack => out.push_str(";100"),
            NamedColor::BrightRed => out.push_str(";101"),
            NamedColor::BrightGreen => out.push_str(";102"),
            NamedColor::BrightYellow => out.push_str(";103"),
            NamedColor::BrightBlue => out.push_str(";104"),
            NamedColor::BrightMagenta => out.push_str(";105"),
            NamedColor::BrightCyan => out.push_str(";106"),
            NamedColor::BrightWhite => out.push_str(";107"),
            NamedColor::Background
            | NamedColor::Foreground
            | NamedColor::BrightForeground
            | NamedColor::DimForeground
            | NamedColor::Cursor => {}
        },
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use super::*;

    #[test]
    fn synced_mirror_strips_osc_52_and_preserves_sgr_roundtrip() {
        let (tx, _rx) = mpsc::sync_channel(8);
        let writable = Arc::new(AtomicBool::new(true));
        let mut mirror = Terminal::spawn_synced_mirror(
            24,
            80,
            &[
                "\x1b[0;1;32mBUILD PASS\x1b[0m".to_string(),
                "normal\x1b]52;c;cHduZWR=\x07 line".to_string(),
            ],
            false,
            tx,
            writable,
        );
        assert!(mirror.take_clipboard_writes().is_empty());
        let (exported, _) = mirror.ansi_styled_lines(100);
        assert_eq!(exported.len(), 2);
        assert!(exported[0].contains("\x1b[0;1;32mBUILD PASS\x1b[0m"));
        assert_eq!(exported[1], "normal line");
    }
}
