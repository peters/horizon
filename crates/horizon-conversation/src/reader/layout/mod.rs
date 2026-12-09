//! Shared layout passes: table/frame normalization, code-block marking,
//! prose color inference, and collapsed tool summary detection.

pub(crate) mod tables;

use std::collections::{HashMap, HashSet};

use super::common::{is_border, trim_spaces};
use super::input::{
    CellAttributes, StyleRun, TerminalColor, TerminalLine, find_line_runs, inspect_line_runs, is_zero_width,
};
use super::raw::{RawDocument, RawParagraph, list_item};

/// Marker prepended to each line of a detected code block.
pub const CODE_MARK: char = '\u{2063}';
/// Normalized representation of a table separator row.
pub const TABLE_RULE: &str = "|---|";
/// Leading quote marker kept on quote paragraphs.
pub const QUOTE_BAR: char = '\u{258E}';

/// One non-person prose line collected during the dry-run layout pass.
#[derive(Clone, Debug)]
pub(crate) struct AnswerLine {
    pub index: usize,
    pub text: String,
    pub quoted: bool,
}

/// Color references and pre-linked table rows resolved by [`mark_layout`].
#[derive(Default)]
pub(crate) struct LayoutColors {
    pub prose: Option<TerminalColor>,
    pub quotes: HashMap<usize, TerminalColor>,
    pub linked_tables: HashMap<usize, RawParagraph>,
}

impl LayoutColors {
    #[must_use]
    pub fn reference(&self, index: usize, quoted: bool) -> Option<TerminalColor> {
        if quoted {
            self.quotes.get(&index).copied()
        } else {
            self.prose
        }
    }
}

/// Run the two-pass layout normalization shared by all agent formats:
/// frames and tables first, then prose color inference and code-block marking
/// when any line carries ANSI styling.
pub(crate) fn mark_layout<F>(plain: Vec<String>, terminal_lines: &[TerminalLine], end: usize, parse: F) -> RawDocument
where
    F: Fn(&[String], &LayoutColors, Option<&mut dyn FnMut(AnswerLine)>) -> RawDocument,
{
    let normalized = tables::mark_tables_and_frames(plain, terminal_lines, end);
    let has_ansi = terminal_lines.iter().take(end).any(TerminalLine::has_ansi);
    if !has_ansi {
        let colors = LayoutColors {
            linked_tables: normalized.linked,
            ..LayoutColors::default()
        };
        return parse(&normalized.lines, &colors, None);
    }

    let mut answers = Vec::new();
    {
        let mut sink = |line: AnswerLine| answers.push(line);
        let _ = parse(&normalized.lines, &LayoutColors::default(), Some(&mut sink));
    }
    let body: Vec<AnswerLine> = answers
        .into_iter()
        .filter(|a| !normalized.in_table.contains(&a.index))
        .collect();
    let provisional = provisional_prose_color(&body, terminal_lines);
    let (marked_lines, in_code) = mark_code(normalized.lines, terminal_lines, end, &normalized.in_table, provisional);
    let prose_lines: Vec<AnswerLine> = body.into_iter().filter(|a| !in_code.contains(&a.index)).collect();
    let mut colors = resolve_prose_colors(&prose_lines, terminal_lines);
    colors.linked_tables = normalized.linked;
    parse(&marked_lines, &colors, None)
}

fn is_not_code_head(ch: char) -> bool {
    matches!(
        ch,
        '●' | '⏺'
            | '❯'
            | '›'
            | '>'
            | '•'
            | '◦'
            | '-'
            | '*'
            | '⎿'
            | '│'
            | '┃'
            | '▎'
            | '◆'
            | '◇'
            | '✓'
            | '✗'
            | '→'
            | '←'
            | '$'
            | '#'
            | '+'
            | '▣'
            | '▸'
            | '▾'
            | '╭'
            | '╰'
    )
}

struct CodeRunItem {
    idx: usize,
    color_count: usize,
    prose_words: usize,
}

fn mark_code(
    mut out: Vec<String>,
    terminal_lines: &[TerminalLine],
    end: usize,
    skip: &HashSet<usize>,
    prose_color: TerminalColor,
) -> (Vec<String>, HashSet<usize>) {
    let mut in_code = HashSet::new();
    let width = (0..end)
        .map(|i| if is_border(&out[i]) { 0 } else { out[i].chars().count() })
        .max()
        .unwrap_or(0);

    let mut last_code_tail: Option<(usize, String)> = None;
    let mut run: Vec<CodeRunItem> = Vec::new();
    let close_run = |run: &mut Vec<CodeRunItem>,
                     out: &mut [String],
                     in_code: &mut HashSet<usize>,
                     last_code_tail: &mut Option<(usize, String)>| {
        if run.len() == 1
            && let Some((tail_idx, tail_text)) = last_code_tail.as_ref()
        {
            let dup_idx = run[0].idx;
            let between_blank = dup_idx > *tail_idx
                && dup_idx <= tail_idx.saturating_add(2)
                && out[(*tail_idx + 1)..dup_idx].iter().all(String::is_empty);
            if between_blank && !tail_text.is_empty() && trim_spaces(&out[dup_idx]) == tail_text {
                out[dup_idx].clear();
                in_code.insert(dup_idx);
                *last_code_tail = None;
                run.clear();
                return;
            }
        }
        let should_mark = run.len() >= 2 || run.iter().any(|item| item.color_count >= 2 && item.prose_words < 3);
        if should_mark {
            let indent = run
                .iter()
                .map(|item| out[item.idx].bytes().take_while(|&b| b == b' ').count())
                .min()
                .unwrap_or(0);
            if let Some(last) = run.last() {
                *last_code_tail = Some((last.idx, trim_spaces(&out[last.idx]).to_owned()));
            }
            for item in run.iter() {
                in_code.insert(item.idx);
                let rest = &out[item.idx][indent..];
                let mut marked = String::with_capacity(out[item.idx].len() + CODE_MARK.len_utf8());
                for _ in 0..indent {
                    marked.push(' ');
                }
                marked.push(CODE_MARK);
                marked.push_str(rest);
                out[item.idx] = marked;
            }
        } else if !run.is_empty() {
            *last_code_tail = None;
        }
        run.clear();
    };

    for i in 0..end {
        let line = &out[i];
        let body = line.trim_start_matches(' ');
        let Some(head) = body.chars().next() else {
            close_run(&mut run, &mut out, &mut in_code, &mut last_code_tail);
            continue;
        };

        if body.len() == line.len()
            || skip.contains(&i)
            || !terminal_lines[i].has_ansi()
            || is_not_code_head(head)
            || (head.is_numeric() && body.chars().skip(1).find(|c| !c.is_numeric()) == Some('.'))
            || trim_spaces(line).ends_with("(ctrl+o to expand)")
        {
            close_run(&mut run, &mut out, &mut in_code, &mut last_code_tail);
            continue;
        }

        let previous = if i > 0 { out[i - 1].as_str() } else { "" };
        let is_hard = previous.is_empty() || run.last().is_some_and(|item| item.idx + 1 == i) || {
            let first_word = body.chars().take_while(|&c| c != ' ').count();
            previous.chars().count() + 1 + first_word <= width
        };
        if !is_hard {
            close_run(&mut run, &mut out, &mut in_code, &mut last_code_tail);
            continue;
        }

        let summary = inspect_line_runs(&terminal_lines[i], 260, prose_color);
        if summary.is_full_row_band {
            close_run(&mut run, &mut out, &mut in_code, &mut last_code_tail);
            continue;
        }
        let count = summary.extra_color_count;
        let prose_words = summary.prose_words.max(summary.default_words);
        if count == 0 {
            close_run(&mut run, &mut out, &mut in_code, &mut last_code_tail);
        } else {
            run.push(CodeRunItem {
                idx: i,
                color_count: count,
                prose_words,
            });
        }
    }
    close_run(&mut run, &mut out, &mut in_code, &mut last_code_tail);
    (out, in_code)
}

fn provisional_prose_color(body: &[AnswerLine], terminal_lines: &[TerminalLine]) -> TerminalColor {
    let mut counts: HashMap<TerminalColor, usize> = HashMap::new();
    let mut taken = 0usize;
    for answer in body.iter().filter(|a| !a.quoted) {
        let map = word_starts(answer, &terminal_lines[answer.index], true, Some(260));
        if let Some((&color, &count)) = map.iter().next() {
            *counts.entry(color).or_insert(0) += count;
            taken += 1;
            if taken >= 40 {
                break;
            }
        }
    }
    preferred_prose_color(&counts).unwrap_or(TerminalColor::DefaultForeground)
}

fn resolve_prose_colors(body: &[AnswerLine], terminal_lines: &[TerminalLine]) -> LayoutColors {
    let plain: Vec<&AnswerLine> = body.iter().filter(|a| !a.quoted).collect();
    let quoted: Vec<&AnswerLine> = body.iter().filter(|a| a.quoted).collect();
    let mut quote_colors: HashMap<usize, TerminalColor> = HashMap::new();
    let mut group: Vec<&AnswerLine> = Vec::new();

    let flush_quote = |group: &mut Vec<&AnswerLine>, map: &mut HashMap<usize, TerminalColor>| {
        if let Some(color) = prose_color(group, terminal_lines) {
            for line in group.iter() {
                map.insert(line.index, color);
            }
        }
        group.clear();
    };

    for &line in &quoted {
        if let Some(last) = group.last()
            && line.index != last.index + 1
        {
            flush_quote(&mut group, &mut quote_colors);
        }
        group.push(line);
    }
    flush_quote(&mut group, &mut quote_colors);

    LayoutColors {
        prose: prose_color(&plain, terminal_lines).or_else(|| prose_color(&quoted, terminal_lines)),
        quotes: quote_colors,
        linked_tables: HashMap::new(),
    }
}

fn prose_color(answers: &[&AnswerLine], terminal_lines: &[TerminalLine]) -> Option<TerminalColor> {
    let mut long_colors: Vec<TerminalColor> = Vec::new();
    for answer in answers.iter().filter(|a| a.text.chars().count() >= 40).take(40) {
        let Some(color) = preferred_prose_color(&word_starts(answer, &terminal_lines[answer.index], false, None))
        else {
            continue;
        };
        if color == TerminalColor::DefaultForeground {
            return Some(color);
        }
        long_colors.push(color);
    }
    if !long_colors.is_empty() {
        let mut votes: HashMap<TerminalColor, usize> = HashMap::new();
        for &color in &long_colors {
            *votes.entry(color).or_insert(0) += 1;
        }
        let mut best: Option<(TerminalColor, usize)> = None;
        for &color in &long_colors {
            let count = votes.get(&color).copied().unwrap_or(0);
            if best.is_none_or(|(_, best_count)| count > best_count) {
                best = Some((color, count));
            }
        }
        if let Some((color, _)) = best {
            return Some(color);
        }
    }

    let mut counts: HashMap<TerminalColor, usize> = HashMap::new();
    for answer in answers.iter().filter(|a| a.text.chars().count() < 40) {
        for (color, count) in word_starts(answer, &terminal_lines[answer.index], false, Some(260)) {
            *counts.entry(color).or_insert(0) += count;
        }
    }
    preferred_prose_color(&counts)
}

fn word_starts(
    answer: &AnswerLine,
    terminal_line: &TerminalLine,
    surrounding_only: bool,
    max_cols: Option<usize>,
) -> HashMap<TerminalColor, usize> {
    let (_, body) = list_item(&answer.text);
    let Some((match_start, runs)) = find_line_runs(body, terminal_line, max_cols) else {
        return HashMap::new();
    };
    prose_word_starts_runs(
        &terminal_line.text,
        runs,
        match_start,
        match_start + body.len(),
        surrounding_only,
    )
}

/// Count word-start foreground colors over a byte range `[range_start, range_end)`
/// of `text` using pre-parsed `runs` to identify the dominant prose color.
#[must_use]
pub(crate) fn prose_word_starts_runs(
    text: &str,
    runs: &[StyleRun],
    range_start: usize,
    range_end: usize,
    surrounding_only: bool,
) -> HashMap<TerminalColor, usize> {
    let mut words: HashMap<TerminalColor, usize> = HashMap::new();
    let mut bold_words: HashMap<TerminalColor, usize> = HashMap::new();
    let mut separators: HashSet<TerminalColor> = HashSet::new();
    let mut punctuation: HashSet<TerminalColor> = HashSet::new();
    let mut first_text: Option<TerminalColor> = None;
    let mut last_text: Option<TerminalColor> = None;
    let mut previous: Option<(char, TerminalColor)> = None;
    let mut in_word = false;
    let mut changed_color = false;

    for run in runs {
        let s = run.start.max(range_start);
        let e = run.end.min(range_end);
        if s >= e {
            continue;
        }
        let Some(slice) = text.get(s..e) else {
            continue;
        };
        for ch in slice.chars() {
            if is_zero_width(ch) {
                continue;
            }
            let word = ch.is_alphabetic() || ch.is_numeric();
            if word && !in_word {
                if run.fg == TerminalColor::DefaultForeground
                    || !run.attributes.intersects(CellAttributes::BOLD | CellAttributes::ITALIC)
                {
                    *words.entry(run.fg).or_insert(0) += 1;
                } else if run.attributes.contains(CellAttributes::BOLD)
                    && !run.attributes.contains(CellAttributes::ITALIC)
                {
                    *bold_words.entry(run.fg).or_insert(0) += 1;
                }
            }
            if let Some((prior, prev_fg)) = previous
                && prev_fg != run.fg
            {
                changed_color = true;
                if prior.is_whitespace() != ch.is_whitespace() {
                    separators.insert(if ch.is_whitespace() { run.fg } else { prev_fg });
                } else if !prior.is_whitespace() && !ch.is_whitespace() && in_word != word {
                    punctuation.insert(if word { prev_fg } else { run.fg });
                }
            }
            if !ch.is_whitespace() {
                if first_text.is_none() {
                    first_text = Some(run.fg);
                }
                last_text = Some(run.fg);
            }
            previous = Some((ch, run.fg));
            in_word = word;
        }
    }

    if !surrounding_only && words.contains_key(&TerminalColor::DefaultForeground) {
        return words;
    }

    let vote = |color: TerminalColor| -> Option<HashMap<TerminalColor, usize>> {
        let count = words.get(&color).copied().unwrap_or(0) + bold_words.get(&color).copied().unwrap_or(0);
        if count > 0 {
            let mut m = HashMap::new();
            m.insert(color, count);
            Some(m)
        } else {
            None
        }
    };

    let sep_votes: Vec<HashMap<TerminalColor, usize>> = separators.iter().copied().filter_map(vote).collect();
    if sep_votes.len() == 1
        && let Some(hit) = sep_votes.into_iter().next()
    {
        return hit;
    }
    if changed_color
        && let Some(first) = first_text
        && Some(first) == last_text
        && let Some(hit) = vote(first)
    {
        return hit;
    }
    let punct_votes: Vec<HashMap<TerminalColor, usize>> = punctuation.iter().copied().filter_map(vote).collect();
    if punct_votes.len() == 1
        && let Some(hit) = punct_votes.into_iter().next()
    {
        return hit;
    }
    if !changed_color && !bold_words.is_empty() {
        let mut merged = words;
        for (color, count) in bold_words {
            *merged.entry(color).or_insert(0) += count;
        }
        return merged;
    }
    if surrounding_only && changed_color {
        HashMap::new()
    } else {
        words
    }
}

/// Choose the unambiguous prose color from word-start counts.
#[must_use]
pub(crate) fn preferred_prose_color(words: &HashMap<TerminalColor, usize>) -> Option<TerminalColor> {
    if words.contains_key(&TerminalColor::DefaultForeground) {
        return Some(TerminalColor::DefaultForeground);
    }
    let (&best_color, &best_count) = words.iter().max_by_key(|(_, count)| **count)?;
    let tie_count = words.values().filter(|&&c| c == best_count).count();
    if tie_count == 1 { Some(best_color) } else { None }
}

/// Detect a collapsed one-line tool summary such as `Read 1 file (ctrl+o to expand)`.
#[must_use]
pub(crate) fn collapsed_tool(plain: &str) -> Option<(String, String)> {
    let t = trim_spaces(plain);
    let suffix = "(ctrl+o to expand)";
    if !t.ends_with(suffix) || t.starts_with('…') || t.starts_with('+') {
        return None;
    }
    let body = trim_spaces(&t[..t.len() - suffix.len()]);
    let mut parts = body.splitn(2, ' ');
    let name = parts.next()?.trim();
    if name.is_empty() {
        return None;
    }
    let arg = parts.next().map_or_else(String::new, str::to_owned);
    Some((name.to_owned(), arg))
}
