//! SGR and OSC 8 escape sequence parsing and run-based line color inspection.

use std::sync::Arc;

use super::{CellAttributes, ReaderLimits, StyleRun, TerminalColor, TerminalLine, opt_arc_eq};

#[derive(Clone, Copy)]
struct SgrStyle {
    fg: TerminalColor,
    bg: TerminalColor,
    attributes: CellAttributes,
}

impl Default for SgrStyle {
    fn default() -> Self {
        Self {
            fg: TerminalColor::DefaultForeground,
            bg: TerminalColor::DefaultBackground,
            attributes: CellAttributes::NONE,
        }
    }
}

/// Result of parsing a single raw escape-bearing line into plain text and
/// bounded, coalesced style runs.
pub(crate) struct ParsedLine {
    pub text: String,
    pub runs: Vec<StyleRun>,
    pub has_links: bool,
}

/// Parse SGR and OSC 8 escape sequences directly into plain text and bounded
/// style runs in one pass without per-cell allocations or link target copies.
#[must_use]
pub(crate) fn parse_sgr_runs(raw: &str, max_cols: Option<usize>) -> ParsedLine {
    let limit = max_cols.map_or(ReaderLimits::MAX_CELLS_PER_LINE, |cols| {
        cols.min(ReaderLimits::MAX_CELLS_PER_LINE)
    });
    let mut text = String::with_capacity(raw.len().min(256));
    let mut runs: Vec<StyleRun> = Vec::new();
    let mut style = SgrStyle::default();
    let mut link_uri: Option<Arc<str>> = None;
    let mut has_links = false;
    let mut cols: usize = 0;
    let mut has_base = false;
    let mut combining_count: usize = 0;

    let bytes = raw.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() {
        let b = bytes[idx];
        if b == 0x1B {
            if runs.len() >= ReaderLimits::MAX_RUNS_PER_LINE && runs.last().is_some_and(|last| last.end < text.len()) {
                idx = advance_escape(raw, idx);
            } else {
                idx = consume_escape(raw, idx, &mut style, &mut link_uri);
            }
            continue;
        }
        // Fast path: contiguous printable ASCII run (0x20..=0x7E).
        if (0x20..=0x7E).contains(&b) {
            let max_ascii = limit
                .saturating_sub(cols)
                .min(ReaderLimits::MAX_LINE_BYTES.saturating_sub(text.len()));
            if max_ascii == 0 {
                break;
            }
            let run_start = idx;
            let scan_end = bytes.len().min(run_start + max_ascii);
            while idx < scan_end && (0x20..=0x7E).contains(&bytes[idx]) {
                idx += 1;
            }
            let count = idx - run_start;
            let start = text.len();
            text.push_str(&raw[run_start..idx]);
            let end = text.len();
            push_style_run(&mut runs, start, end, style, link_uri.as_ref(), &mut has_links);
            cols += count;
            has_base = true;
            combining_count = 0;
            continue;
        }
        let Some(ch) = raw[idx..].chars().next() else {
            break;
        };
        let v = ch as u32;
        idx += ch.len_utf8();
        if v == 0x09 {
            let tab_width = 8 - (cols % 8);
            let count = tab_width
                .min(limit.saturating_sub(cols))
                .min(ReaderLimits::MAX_LINE_BYTES.saturating_sub(text.len()));
            if count > 0 {
                let start = text.len();
                for _ in 0..count {
                    text.push(' ');
                }
                let end = text.len();
                push_style_run(&mut runs, start, end, style, link_uri.as_ref(), &mut has_links);
                cols += count;
            }
            has_base = false;
            combining_count = 0;
        } else if v < 0x20 || (0x7F..0xA0).contains(&v) {
            // Skip C0/C1 control characters other than ESC and TAB.
        } else if is_zero_width(ch) {
            if has_base
                && combining_count < ReaderLimits::MAX_COMBINING_SCALARS
                && text.len() + ch.len_utf8() <= ReaderLimits::MAX_LINE_BYTES
            {
                let prev_end = text.len();
                text.push(ch);
                if let Some(last) = runs.last_mut()
                    && last.end == prev_end
                {
                    last.end = text.len();
                }
                combining_count += 1;
            }
        } else {
            let width = if is_wide_scalar(v) { 2 } else { 1 };
            if cols + width > limit || text.len() + ch.len_utf8() > ReaderLimits::MAX_LINE_BYTES {
                break;
            }
            let start = text.len();
            text.push(ch);
            let end = text.len();
            push_style_run(&mut runs, start, end, style, link_uri.as_ref(), &mut has_links);
            cols += width;
            has_base = true;
            combining_count = 0;
        }
    }
    ParsedLine { text, runs, has_links }
}

#[inline]
fn push_style_run(
    runs: &mut Vec<StyleRun>,
    start: usize,
    end: usize,
    style: SgrStyle,
    link_uri: Option<&Arc<str>>,
    has_links: &mut bool,
) {
    if start == end {
        return;
    }
    if let Some(last) = runs.last_mut()
        && last.end == start
        && last.fg == style.fg
        && last.bg == style.bg
        && last.attributes == style.attributes
        && opt_arc_eq(last.link_uri.as_ref(), link_uri)
    {
        last.end = end;
        return;
    }
    if runs.len() < ReaderLimits::MAX_RUNS_PER_LINE {
        if link_uri.is_some() {
            *has_links = true;
        }
        runs.push(StyleRun {
            start,
            end,
            fg: style.fg,
            bg: style.bg,
            attributes: style.attributes,
            link_uri: link_uri.cloned(),
        });
    }
}

fn consume_escape(raw: &str, esc_idx: usize, style: &mut SgrStyle, link_uri: &mut Option<Arc<str>>) -> usize {
    let bytes = raw.as_bytes();
    let next = esc_idx + 1;
    if next >= bytes.len() {
        return bytes.len();
    }
    match bytes[next] {
        0x5B => consume_csi(raw, next + 1, style),
        0x5D | 0x50 | 0x58 | 0x5E | 0x5F => {
            let start = next + 1;
            let is_osc = bytes[next] == 0x5D;
            let (stop, resume) = string_end(raw, start, is_osc);
            if is_osc {
                let payload = &bytes[start..stop];
                if let Some(rest) = payload.strip_prefix(b"8;") {
                    *link_uri = if resume > stop { osc8_target(rest) } else { None };
                }
            }
            resume
        }
        _ => {
            let mut cur = next;
            while cur < bytes.len() && (0x20..=0x2F).contains(&bytes[cur]) {
                cur += 1;
            }
            if cur < bytes.len() && (0x30..=0x7E).contains(&bytes[cur]) {
                cur + 1
            } else {
                cur
            }
        }
    }
}

#[inline]
fn consume_csi(raw: &str, start: usize, style: &mut SgrStyle) -> usize {
    let bytes = raw.as_bytes();
    let mut cur = start;
    let mut param_end = start;
    let mut has_intermediate = false;
    let mut valid_sgr = true;

    while cur < bytes.len() {
        let b = bytes[cur];
        if (0x30..=0x3F).contains(&b) {
            if !has_intermediate {
                param_end = cur + 1;
            }
            valid_sgr = valid_sgr && (b.is_ascii_digit() || b == b';' || b == b':');
            cur += 1;
        } else if (0x20..=0x2F).contains(&b) {
            has_intermediate = true;
            cur += 1;
        } else if (0x40..=0x7E).contains(&b) {
            if b == b'm' && !has_intermediate && valid_sgr && param_end - start <= ReaderLimits::MAX_CSI_PARAM_BYTES {
                apply_sgr(&bytes[start..param_end], style);
            }
            return cur + 1;
        } else {
            return cur;
        }
    }
    bytes.len()
}

fn osc8_target(payload: &[u8]) -> Option<Arc<str>> {
    let sep = payload.iter().position(|&b| b == b';')?;
    let uri = &payload[sep + 1..];
    if uri.is_empty() || uri.len() > ReaderLimits::MAX_LINK_BYTES {
        return None;
    }
    let target = String::from_utf8_lossy(uri);
    if target.chars().any(char::is_control) {
        return None;
    }
    Some(Arc::from(target.as_ref()))
}

fn string_end(raw: &str, start: usize, allow_bel: bool) -> (usize, usize) {
    let bytes = raw.as_bytes();
    let mut cur = start;
    while cur < bytes.len() {
        let b = bytes[cur];
        if allow_bel && b == 0x07 {
            return (cur, cur + 1);
        }
        if b == 0x1B {
            let after = cur + 1;
            let resume = if after < bytes.len() && bytes[after] == 0x5C {
                after + 1
            } else {
                cur
            };
            return (cur, resume);
        }
        cur += 1;
    }
    (bytes.len(), bytes.len())
}

/// Advance past a single escape sequence starting at `esc_idx`.
#[must_use]
pub(crate) fn advance_escape(raw: &str, esc_idx: usize) -> usize {
    let bytes = raw.as_bytes();
    let next = esc_idx + 1;
    if next >= bytes.len() {
        return bytes.len();
    }
    let lead = bytes[next];
    let mut cur = next + 1;
    if lead == 0x5B {
        while cur < bytes.len() {
            let b = bytes[cur];
            cur += 1;
            if (0x40..=0x7E).contains(&b) {
                return cur;
            }
        }
        return bytes.len();
    }
    match lead {
        0x5D | 0x50 | 0x58 | 0x5E | 0x5F => string_end(raw, cur, lead == 0x5D).1,
        _ => {
            if let Some(ch) = raw[next..].chars().next() {
                next + ch.len_utf8()
            } else {
                bytes.len()
            }
        }
    }
}

/// Summary of foreground colors, prose word counts, and full-row background
/// band for a single pre-parsed [`TerminalLine`] (up to `max_cols` columns).
pub(crate) struct LineSgrSummary {
    pub is_full_row_band: bool,
    pub extra_color_count: usize,
    pub prose_words: usize,
    pub default_words: usize,
    pub all_bold: bool,
    pub uncolored_non_space: usize,
    pub has_uncolored_code_syntax: bool,
    pub ends_with_uncolored_sentence_stop: bool,
    pub ends_with_uncolored_colon: bool,
    /// The first character that is not a space has the plain text color.
    pub starts_uncolored: bool,
}

/// Inspect foreground/background colors across up to `max_cols` display columns
/// of a pre-parsed [`TerminalLine`] with zero heap allocations.
#[must_use]
pub(crate) fn inspect_line_runs(line: &TerminalLine, max_cols: usize, prose_color: TerminalColor) -> LineSgrSummary {
    inspect_line_runs_from(line, 0, max_cols, prose_color)
}

/// Inspect foreground/background colors across up to `max_cols` display columns
/// of `line`, skipping any runs before `skip_bytes`.
#[must_use]
pub(crate) fn inspect_line_runs_from(
    line: &TerminalLine,
    skip_bytes: usize,
    max_cols: usize,
    prose_color: TerminalColor,
) -> LineSgrSummary {
    let mut col = 0usize;
    let mut first_bg: Option<TerminalColor> = None;
    let mut all_same_bg = true;
    let mut first_extra: Option<TerminalColor> = None;
    let mut extra_color_count = 0usize;
    let mut prose_words = 0usize;
    let mut default_words = 0usize;
    let mut in_word = false;
    let mut saw_non_space = false;
    let mut all_bold = true;
    let mut uncolored_non_space = 0usize;
    let mut has_uncolored_code_syntax = false;
    let mut prev_was_non_space = false;
    let mut last_non_space: Option<(char, bool)> = None;
    let mut starts_uncolored = false;

    'runs: for run in &line.runs {
        if run.end <= skip_bytes {
            continue;
        }
        let start = run.start.max(skip_bytes);
        let Some(slice) = line.text.get(start..run.end) else {
            continue;
        };
        let is_uncolored = run.fg == prose_color || run.fg == TerminalColor::DefaultForeground;
        for ch in slice.chars() {
            if is_zero_width(ch) {
                continue;
            }
            let width = if is_wide_scalar(ch as u32) { 2 } else { 1 };
            if col + width > max_cols {
                break 'runs;
            }
            if col == 0 {
                first_bg = Some(run.bg);
            } else if first_bg != Some(run.bg) {
                all_same_bg = false;
            }
            let letter = ch.is_alphabetic();
            if letter && !in_word && !run.attributes.intersects(CellAttributes::BOLD | CellAttributes::ITALIC) {
                if run.fg == prose_color {
                    prose_words += 1;
                }
                if run.fg == TerminalColor::DefaultForeground {
                    default_words += 1;
                }
            }
            in_word = letter;
            if ch == ' ' {
                prev_was_non_space = false;
            } else {
                if !saw_non_space {
                    starts_uncolored = is_uncolored;
                }
                saw_non_space = true;
                if !run.attributes.contains(CellAttributes::BOLD) {
                    all_bold = false;
                }
                if is_uncolored {
                    uncolored_non_space += 1;
                    if matches!(ch, '=' | '{' | '}' | '[' | ']' | ';') || (ch == '(' && prev_was_non_space) {
                        has_uncolored_code_syntax = true;
                    }
                } else if first_extra.is_none() {
                    first_extra = Some(run.fg);
                    extra_color_count = 1;
                } else if first_extra != Some(run.fg) {
                    extra_color_count = 2;
                }
                last_non_space = Some((ch, is_uncolored));
                prev_was_non_space = true;
            }
            col += width;
        }
    }

    let is_full_row_band =
        col >= 20 && all_same_bg && first_bg.is_some_and(|bg| bg != TerminalColor::DefaultBackground);
    let ends_with_uncolored_sentence_stop = matches!(last_non_space, Some(('.' | '?' | '!', true)));
    let ends_with_uncolored_colon = matches!(last_non_space, Some((':', true)));

    LineSgrSummary {
        is_full_row_band,
        extra_color_count,
        prose_words,
        default_words,
        all_bold: saw_non_space && all_bold,
        uncolored_non_space,
        has_uncolored_code_syntax,
        ends_with_uncolored_sentence_stop,
        ends_with_uncolored_colon,
        starts_uncolored,
    }
}

/// Return the byte offset in `text` after at most `max_cols` display columns.
#[must_use]
pub(crate) fn byte_end_for_cols(text: &str, max_cols: usize) -> usize {
    let mut col = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if is_zero_width(ch) {
            continue;
        }
        let width = if is_wide_scalar(ch as u32) { 2 } else { 1 };
        if col + width > max_cols {
            return byte_idx;
        }
        col += width;
    }
    text.len()
}

#[inline]
fn apply_sgr(bytes: &[u8], style: &mut SgrStyle) {
    if bytes.is_empty() {
        *style = SgrStyle::default();
        return;
    }
    let mut pos = 0usize;
    loop {
        let tok_start = pos;
        let mut has_colon = false;
        while pos < bytes.len() && bytes[pos] != b';' {
            if bytes[pos] == b':' {
                has_colon = true;
            }
            pos += 1;
        }
        let tok = &bytes[tok_start..pos];
        let mut has_next = pos < bytes.len();
        if has_next {
            pos += 1;
        }

        if has_colon {
            let mut sub_buf = [None; 8];
            let mut sub_count = 0usize;
            for part in tok.split(|&b| b == b':') {
                if sub_count < sub_buf.len() {
                    sub_buf[sub_count] = parse_uint(part);
                    sub_count += 1;
                }
            }
            apply_colon_sgr(&sub_buf[..sub_count], style);
        } else if let Some(code) = if tok.is_empty() { Some(0) } else { parse_uint(tok) } {
            if code == 38 || code == 48 {
                if let Some(c) = parse_extended_color_stream(bytes, &mut pos, &mut has_next) {
                    if code == 38 {
                        style.fg = c;
                    } else {
                        style.bg = c;
                    }
                }
            } else {
                apply_simple_code(code, style);
            }
        }
        if !has_next {
            break;
        }
    }
}

#[inline]
fn next_sgr_token<'a>(bytes: &'a [u8], pos: &mut usize, has_next: &mut bool) -> Option<&'a [u8]> {
    if !*has_next {
        return None;
    }
    let start = *pos;
    while *pos < bytes.len() && bytes[*pos] != b';' {
        *pos += 1;
    }
    let tok = &bytes[start..*pos];
    *has_next = *pos < bytes.len();
    if *has_next {
        *pos += 1;
    }
    Some(tok)
}

#[inline]
fn parse_extended_color_stream(bytes: &[u8], pos: &mut usize, has_next: &mut bool) -> Option<TerminalColor> {
    let saved_pos = *pos;
    let saved_has_next = *has_next;
    let mode_tok = next_sgr_token(bytes, pos, has_next)?;
    let Some(mode) = parse_uint(mode_tok) else {
        *pos = saved_pos;
        *has_next = saved_has_next;
        return None;
    };
    if mode == 5 {
        let idx_tok = next_sgr_token(bytes, pos, has_next)?;
        return parse_uint(idx_tok)
            .and_then(|n| u8::try_from(n).ok())
            .map(TerminalColor::Ansi);
    }
    if mode != 2 {
        *pos = saved_pos;
        *has_next = saved_has_next;
        return None;
    }
    let r_tok = next_sgr_token(bytes, pos, has_next)?;
    let g_tok = next_sgr_token(bytes, pos, has_next)?;
    let b_tok = next_sgr_token(bytes, pos, has_next)?;
    parse_rgb(parse_uint(r_tok), parse_uint(g_tok), parse_uint(b_tok))
}

fn parse_rgb(r: Option<u32>, g: Option<u32>, b: Option<u32>) -> Option<TerminalColor> {
    let (r, g, b) = (r?, g?, b?);
    let r = u8::try_from(r).ok()?;
    let g = u8::try_from(g).ok()?;
    let b = u8::try_from(b).ok()?;
    Some(TerminalColor::Rgb(r, g, b))
}

fn apply_colon_sgr(subs: &[Option<u32>], style: &mut SgrStyle) {
    let Some(first) = subs.first().copied().flatten() else {
        return;
    };
    if first != 38 && first != 48 {
        apply_simple_code(first, style);
        return;
    }
    if subs.len() < 3 {
        return;
    }
    let Some(mode) = subs[1] else {
        return;
    };
    let color = if mode == 5 {
        subs[2].and_then(|n| u8::try_from(n).ok()).map(TerminalColor::Ansi)
    } else if mode == 2 && subs.len() >= 5 {
        if subs.len() >= 6 {
            parse_rgb(subs[3], subs[4], subs[5])
        } else {
            parse_rgb(subs[2], subs[3], subs[4])
        }
    } else {
        None
    };
    if let Some(c) = color {
        if first == 38 {
            style.fg = c;
        } else {
            style.bg = c;
        }
    }
}

#[inline]
fn apply_simple_code(code: u32, style: &mut SgrStyle) {
    match code {
        0 => *style = SgrStyle::default(),
        1 => style.attributes.insert(CellAttributes::BOLD),
        2 => style.attributes.insert(CellAttributes::DIM),
        3 => style.attributes.insert(CellAttributes::ITALIC),
        4 => style.attributes.insert(CellAttributes::UNDERLINE),
        7 => style.attributes.insert(CellAttributes::INVERSE),
        9 => style.attributes.insert(CellAttributes::STRIKETHROUGH),
        22 => style.attributes.remove(CellAttributes::BOLD | CellAttributes::DIM),
        23 => style.attributes.remove(CellAttributes::ITALIC),
        24 => style.attributes.remove(CellAttributes::UNDERLINE),
        27 => style.attributes.remove(CellAttributes::INVERSE),
        29 => style.attributes.remove(CellAttributes::STRIKETHROUGH),
        30..=37 => {
            if let Ok(n) = u8::try_from(code - 30) {
                style.fg = TerminalColor::Ansi(n);
            }
        }
        39 => style.fg = TerminalColor::DefaultForeground,
        40..=47 => {
            if let Ok(n) = u8::try_from(code - 40) {
                style.bg = TerminalColor::Ansi(n);
            }
        }
        49 => style.bg = TerminalColor::DefaultBackground,
        90..=97 => {
            if let Ok(n) = u8::try_from(code - 90 + 8) {
                style.fg = TerminalColor::Ansi(n);
            }
        }
        100..=107 => {
            if let Ok(n) = u8::try_from(code - 100 + 8) {
                style.bg = TerminalColor::Ansi(n);
            }
        }
        _ => {}
    }
}

#[inline]
fn parse_uint(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() {
        return None;
    }
    let mut value: u32 = 0;
    for &b in bytes {
        if !b.is_ascii_digit() || value > 100_000 {
            return None;
        }
        value = value * 10 + u32::from(b - b'0');
    }
    Some(value)
}

/// Return the terminal column width (`0`, `1`, or `2`) of a Unicode scalar.
#[must_use]
pub(crate) fn display_width(ch: char) -> usize {
    let v = ch as u32;
    if v < 0x20 || (0x7F..0xA0).contains(&v) || is_zero_width(ch) {
        0
    } else if is_wide_scalar(v) {
        2
    } else {
        1
    }
}

pub(crate) fn is_zero_width(ch: char) -> bool {
    let v = ch as u32;
    matches!(
        v,
        0x00AD
            | 0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0xFEFF
            | 0xE0100..=0xE01EF
    )
}

fn is_wide_scalar(v: u32) -> bool {
    if v < 0x1100 {
        return false;
    }
    matches!(
        v,
        0x1100..=0x115F
            | 0x231A..=0x231B
            | 0x2329..=0x232A
            | 0x23E9..=0x23EC
            | 0x23F0
            | 0x23F3
            | 0x25FD..=0x25FE
            | 0x2614..=0x2615
            | 0x2648..=0x2653
            | 0x267F
            | 0x2693
            | 0x26A1
            | 0x26AA..=0x26AB
            | 0x26BD..=0x26BE
            | 0x26C4..=0x26C5
            | 0x26CE
            | 0x26D4
            | 0x26EA
            | 0x26F2..=0x26F3
            | 0x26F5
            | 0x26FA
            | 0x26FD
            | 0x2705
            | 0x270A..=0x270B
            | 0x2728
            | 0x274C
            | 0x274E
            | 0x2753..=0x2755
            | 0x2757
            | 0x2795..=0x2797
            | 0x27B0
            | 0x27BF
            | 0x2B1B..=0x2B1C
            | 0x2B50
            | 0x2B55
            | 0x2E80..=0x303E
            | 0x3041..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0xA4CF
            | 0xA960..=0xA97F
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF01..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F004
            | 0x1F0CF
            | 0x1F18E
            | 0x1F191..=0x1F19A
            | 0x1F1E6..=0x1F1FF
            | 0x1F200..=0x1F2FF
            | 0x1F300..=0x1F64F
            | 0x1F680..=0x1F6FF
            | 0x1F900..=0x1F9FF
            | 0x1FA00..=0x1FAFF
            | 0x20000..=0x2FFFD
            | 0x30000..=0x3FFFD
    )
}
