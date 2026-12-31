//! Shared layout passes: table/frame normalization, code-block marking,
//! prose color inference, and collapsed tool summary detection.

pub(crate) mod tables;

mod code_groups;
mod hook_output;
mod indented;
mod prose_row;
mod text_rows;

use std::collections::{HashMap, HashSet};

use super::common::trim_spaces;
use super::input::{
    CellAttributes, LineSgrSummary, StyleRun, TerminalColor, TerminalLine, find_line_runs, inspect_line_runs,
    inspect_line_runs_from, is_zero_width,
};
use super::raw::{RawParagraph, list_item};
use super::split_words;
use super::stability::LayoutStability;
use super::wrap::{WrapInfo, compute_wrap_info_with_min_width};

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

/// Color references, pre-linked table rows, and wrapped-continuation info
/// resolved by [`mark_layout`].
#[derive(Default)]
pub(crate) struct LayoutColors {
    pub prose: Option<TerminalColor>,
    pub quotes: HashMap<usize, TerminalColor>,
    pub linked_tables: HashMap<usize, RawParagraph>,
    pub wrap: WrapInfo,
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

/// How a program draws the code blocks of a reply.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CodeStyle {
    /// No known rule. The colors of each row are the only evidence.
    Colored,
    /// The program colors only a part of its code, with the basic palette.
    PartlyColored,
    /// The program colors all of its code and draws a blank row around it.
    SetApart,
    /// Each part of a reply has its own column. The reader of the program
    /// marked the code rows before this pass (CONV-171).
    Columns,
}

/// What the layout pass must know about the program that wrote the rows.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LayoutRules {
    pub allow_col0_prose: bool,
    pub code_style: CodeStyle,
    pub min_window_width: usize,
}

/// Run the two-pass layout normalization shared by all agent formats:
/// frames and tables first, then prose color inference and code-block marking
/// when any line carries ANSI styling.
///
/// Also returns [`LayoutStability`] describing the whole-window invariants
/// observed during layout normalization.
pub(crate) fn mark_layout<F, T>(
    plain: Vec<String>,
    terminal_lines: &[TerminalLine],
    end: usize,
    window_base: u64,
    rules: LayoutRules,
    parse: F,
) -> (T, LayoutStability)
where
    F: Fn(&[String], &LayoutColors, Option<&mut dyn FnMut(AnswerLine)>) -> T,
{
    let is_set_apart = rules.code_style == CodeStyle::SetApart;
    let normalized = tables::mark_tables_and_frames(plain, terminal_lines, end, is_set_apart);
    let unstable_from_line = normalized
        .unstable_from_idx
        .map(|idx| window_base.saturating_add(idx as u64));
    let has_table_at_start = normalized.has_table_at_start;
    let mut wrap = compute_wrap_info_with_min_width(
        &normalized.lines,
        terminal_lines,
        end,
        Some(&normalized.in_table),
        rules.allow_col0_prose,
        rules.min_window_width,
    );
    if is_set_apart {
        split_words::mark(&mut wrap, &terminal_lines[..end]);
    }
    if rules.code_style == CodeStyle::Columns {
        wrap.follow_columns(
            &normalized.lines[..end],
            &terminal_lines[..end],
            &normalized.in_table,
            rules.min_window_width,
        );
    }
    let max_line_width = wrap.max_line_width;
    let earliest_max_line_width_line = wrap
        .earliest_max_line_width_idx
        .map(|idx| window_base.saturating_add(idx as u64));
    let max_line_width_line = wrap
        .max_line_width_idx
        .map(|idx| window_base.saturating_add(idx as u64));
    let min_soft_wrap_threshold = wrap.min_soft_wrap_threshold;

    let has_ansi = terminal_lines.iter().take(end).any(TerminalLine::has_ansi);
    if !has_ansi {
        let colors = LayoutColors {
            linked_tables: normalized.linked,
            wrap,
            ..LayoutColors::default()
        };
        let doc = parse(&normalized.lines, &colors, None);
        let stability = LayoutStability {
            has_ansi: false,
            max_line_width,
            earliest_max_line_width_line,
            max_line_width_line,
            min_soft_wrap_threshold,
            unstable_from_line,
            has_table_at_start,
            ..LayoutStability::default()
        };
        return (doc, stability);
    }

    let mut answers = Vec::new();
    {
        let dry_colors = LayoutColors {
            wrap: wrap.clone(),
            ..LayoutColors::default()
        };
        let mut sink = |line: AnswerLine| answers.push(line);
        let _ = parse(&normalized.lines, &dry_colors, Some(&mut sink));
    }
    let body: Vec<AnswerLine> = answers
        .into_iter()
        .filter(|a| !normalized.in_table.contains(&a.index) && !a.text.starts_with(CODE_MARK))
        .collect();
    let has_styled_answer_lines = !body.is_empty();
    let prov = provisional_prose_color_info(&body, terminal_lines);
    let not_code = text_rows::never_code(normalized.in_table, &normalized.lines, terminal_lines, rules.code_style);
    let context = CodeContext {
        skip: &not_code,
        answers: body.iter().filter(|a| !a.quoted).map(|a| a.index).collect(),
        prose_color: prov.color,
        wrap: &wrap,
        code_style: rules.code_style,
    };
    let (marked_lines, in_code) = mark_code(normalized.lines, terminal_lines, end, &context);
    let prose_lines: Vec<AnswerLine> = body.into_iter().filter(|a| !in_code.contains(&a.index)).collect();
    let (mut colors, prose_info) = resolve_prose_colors_info(&prose_lines, terminal_lines);
    colors.linked_tables = normalized.linked;
    colors.wrap = wrap;
    let doc = parse(&marked_lines, &colors, None);
    let stability = LayoutStability {
        has_ansi: true,
        has_styled_answer_lines,
        provisional_prose_color: Some(prov.color),
        provisional_locked: prov.locked,
        all_provisional_default_fg: prov.all_default_fg,
        prose_color: colors.prose,
        prose_color_locked: prose_info.locked,
        all_prose_default_fg: prose_info.all_default_fg,
        max_line_width,
        earliest_max_line_width_line,
        max_line_width_line,
        min_soft_wrap_threshold,
        unstable_from_line,
        has_table_at_start,
    };
    (doc, stability)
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
    marker_prefix: Option<usize>,
    color_count: usize,
    prose_words: usize,
    is_code_colored: bool,
    is_whole_row_colored: bool,
    is_code_candidate: bool,
    is_blank: bool,
    is_answer: bool,
}

fn agent_marker_prefix_len(line: &str) -> Option<usize> {
    ["● ", "⏺ ", "• "]
        .iter()
        .find(|&&prefix| line.starts_with(prefix))
        .map(|prefix| prefix.len())
}

fn is_whole_row_code_colored(summary: &LineSgrSummary) -> bool {
    let count = summary.extra_color_count;
    count > 0
        && !(summary.all_bold && count <= 1)
        && summary.prose_words == 0
        && summary.default_words == 0
        && summary.uncolored_non_space == 0
}

fn is_code_colored(summary: &LineSgrSummary) -> bool {
    let count = summary.extra_color_count;
    if count == 0 || (summary.all_bold && count <= 1) {
        return false;
    }
    if is_whole_row_code_colored(summary) {
        return true;
    }
    if summary.ends_with_uncolored_sentence_stop {
        return false;
    }
    if summary.ends_with_uncolored_colon && !summary.has_uncolored_code_syntax {
        return false;
    }
    let prose_words = summary.prose_words.max(summary.default_words);
    prose_words == 0 || (count >= 2 && prose_words < 3) || (prose_words < 3 && summary.has_uncolored_code_syntax)
}

/// A row with one or more code colors, fewer than three uncolored words and
/// no uncolored sentence end. It is not code evidence by itself, but it can
/// be the first line of a run that a code-evidenced line confirms later.
fn is_code_candidate(summary: &LineSgrSummary) -> bool {
    let count = summary.extra_color_count;
    if count == 0 || (summary.all_bold && count <= 1) {
        return false;
    }
    if summary.ends_with_uncolored_sentence_stop || summary.ends_with_uncolored_colon {
        return false;
    }
    summary.prose_words.max(summary.default_words) < 3
}

#[derive(Default)]
struct CodeRunState {
    items: Vec<CodeRunItem>,
    pending_blanks: Vec<usize>,
    block_indent: Option<usize>,
}

impl CodeRunState {
    fn is_confirmed(&self) -> bool {
        let colored_count = self
            .items
            .iter()
            .filter(|item| !item.is_blank && item.is_code_colored)
            .count();
        colored_count >= 2
            || self
                .items
                .iter()
                .any(|item| !item.is_blank && item.is_code_colored && item.color_count >= 2 && item.prose_words < 3)
    }

    fn can_bridge_blank(&self) -> bool {
        self.is_confirmed()
            || self
                .items
                .iter()
                .any(|item| !item.is_blank && item.is_whole_row_colored)
    }

    /// One indented candidate first line holds the blank lines after it until
    /// the next line shows whether the run continues (CONV-91).
    fn is_candidate_start(&self) -> bool {
        matches!(self.items.as_slice(), [first] if first.marker_prefix.is_none() && first.is_code_candidate)
    }

    fn last_idx(&self) -> Option<usize> {
        self.pending_blanks
            .last()
            .copied()
            .or_else(|| self.items.last().map(|item| item.idx))
    }

    fn follows_colored_answer(&self) -> bool {
        self.pending_blanks.is_empty()
            && self
                .items
                .last()
                .is_some_and(|last| last.is_answer && last.is_code_colored)
    }

    fn last_is_answer(&self) -> bool {
        self.items.last().is_some_and(|item| item.is_answer)
    }

    fn flush(&mut self, out: &mut [String], in_code: &mut HashSet<usize>) {
        let non_blank_len = self.items.iter().filter(|item| !item.is_blank).count();
        let should_mark = non_blank_len >= 2
            || self
                .items
                .iter()
                .any(|item| !item.is_blank && item.is_code_colored && item.color_count >= 2 && item.prose_words < 3);
        if should_mark {
            let indent = self
                .items
                .iter()
                .filter(|item| item.marker_prefix.is_none() && !item.is_blank)
                .map(|item| out[item.idx].bytes().take_while(|&b| b == b' ').count())
                .min()
                .unwrap_or(0);
            for item in &self.items {
                in_code.insert(item.idx);
                out[item.idx] = mark_code_line(&out[item.idx], item, indent);
            }
        }
        self.items.clear();
        self.pending_blanks.clear();
        self.block_indent = None;
    }

    fn push_indented(
        &mut self,
        idx: usize,
        line_indent: usize,
        is_answer: bool,
        summary: Option<&LineSgrSummary>,
        out: &mut [String],
        in_code: &mut HashSet<usize>,
    ) {
        let count = summary.map_or(0, |s| s.extra_color_count);
        let prose_words = summary.map_or(0, |s| s.prose_words.max(s.default_words));
        let is_heading_styled = summary.is_some_and(|s| s.all_bold && s.extra_color_count <= 1);
        let colored = summary.is_some_and(is_code_colored);
        let whole_row_colored = summary.is_some_and(is_whole_row_code_colored);
        let code_candidate = colored || summary.is_some_and(is_code_candidate);
        let item = CodeRunItem {
            idx,
            marker_prefix: None,
            color_count: count,
            prose_words,
            is_code_colored: colored,
            is_whole_row_colored: whole_row_colored,
            is_code_candidate: code_candidate,
            is_blank: false,
            is_answer,
        };

        if self.items.is_empty() {
            if count > 0 && !is_heading_styled {
                self.items.push(item);
                self.block_indent = Some(line_indent);
            }
            return;
        }

        let marker_unconfirmed =
            self.items.first().is_some_and(|first| first.marker_prefix.is_some()) && !self.is_confirmed();

        if self.pending_blanks.is_empty() {
            let accept_colored = if marker_unconfirmed {
                colored
            } else {
                count > 0 && !is_heading_styled
            };
            if accept_colored || (is_answer && self.last_is_answer() && self.is_confirmed()) {
                self.items.push(item);
                if count > 0 {
                    self.block_indent = Some(self.block_indent.map_or(line_indent, |b| b.min(line_indent)));
                }
            } else {
                self.flush(out, in_code);
                if marker_unconfirmed && count > 0 && !is_heading_styled {
                    self.items.push(item);
                    self.block_indent = Some(line_indent);
                }
            }
        } else if is_answer && (colored || (self.is_confirmed() && self.block_indent.is_some_and(|b| line_indent > b)))
        {
            for blank_idx in self.pending_blanks.drain(..) {
                self.items.push(CodeRunItem {
                    idx: blank_idx,
                    marker_prefix: None,
                    color_count: 0,
                    prose_words: 0,
                    is_code_colored: false,
                    is_whole_row_colored: false,
                    is_code_candidate: false,
                    is_blank: true,
                    is_answer: true,
                });
            }
            self.items.push(item);
            if colored {
                self.block_indent = Some(self.block_indent.map_or(line_indent, |b| b.min(line_indent)));
            }
        } else {
            self.flush(out, in_code);
            if count > 0 && !is_heading_styled {
                self.items.push(item);
                self.block_indent = Some(line_indent);
            }
        }
    }
}

fn mark_code_line(line: &str, item: &CodeRunItem, indent: usize) -> String {
    if let Some(marker_len) = item.marker_prefix {
        let mut marked = String::with_capacity(line.len() + CODE_MARK.len_utf8());
        marked.push_str(&line[..marker_len]);
        marked.push(CODE_MARK);
        marked.push_str(&line[marker_len..]);
        marked
    } else if item.is_blank {
        let mut marked = String::with_capacity(indent + CODE_MARK.len_utf8());
        for _ in 0..indent {
            marked.push(' ');
        }
        marked.push(CODE_MARK);
        marked
    } else {
        let mut marked = String::with_capacity(line.len() + CODE_MARK.len_utf8());
        let rest = &line[indent..];
        for _ in 0..indent {
            marked.push(' ');
        }
        marked.push(CODE_MARK);
        marked.push_str(rest);
        marked
    }
}

fn classify_marker_code_line(
    idx: usize,
    line: &str,
    marker_len: usize,
    terminal_line: &TerminalLine,
    skip: &HashSet<usize>,
    prose_color: TerminalColor,
) -> Option<CodeRunItem> {
    let body = line[marker_len..].trim_start_matches(' ');
    let head = body.chars().next()?;
    if skip.contains(&idx)
        || !terminal_line.has_ansi()
        || is_not_code_head(head)
        || (head.is_numeric() && body.chars().skip(1).find(|c| !c.is_numeric()) == Some('.'))
        || trim_spaces(line).ends_with("(ctrl+o to expand)")
    {
        return None;
    }
    let summary = inspect_line_runs_from(terminal_line, marker_len, 260, prose_color);
    if summary.is_full_row_band || !is_code_colored(&summary) || prose_row::has_action_links(terminal_line, marker_len)
    {
        return None;
    }
    let prose_words = summary.prose_words.max(summary.default_words);
    Some(CodeRunItem {
        idx,
        marker_prefix: Some(marker_len),
        color_count: summary.extra_color_count,
        prose_words,
        is_code_colored: true,
        is_whole_row_colored: is_whole_row_code_colored(&summary),
        is_code_candidate: true,
        is_blank: false,
        is_answer: true,
    })
}

/// A row that starts with a character of the reader or with a list number is
/// not code on its own.
fn is_reserved_head(head: char, body: &str) -> bool {
    is_not_code_head(head) || (head.is_numeric() && body.chars().skip(1).find(|c| !c.is_numeric()) == Some('.'))
}

struct CodeContext<'a> {
    skip: &'a HashSet<usize>,
    /// Rows of the reply that are not in a quote.
    answers: HashSet<usize>,
    prose_color: TerminalColor,
    wrap: &'a WrapInfo,
    code_style: CodeStyle,
}

/// The code rows of the reply. Columns already marked them for a program that
/// sets its code apart by columns; the colors decide for the other programs.
fn mark_code(
    lines: Vec<String>,
    terminal_lines: &[TerminalLine],
    end: usize,
    context: &CodeContext<'_>,
) -> (Vec<String>, HashSet<usize>) {
    if context.code_style == CodeStyle::Columns {
        let marked = (0..end).filter(|&row| lines[row].contains(CODE_MARK)).collect();
        return (lines, marked);
    }
    mark_colored_code(lines, terminal_lines, end, context)
}

fn mark_colored_code(
    mut out: Vec<String>,
    terminal_lines: &[TerminalLine],
    end: usize,
    context: &CodeContext<'_>,
) -> (Vec<String>, HashSet<usize>) {
    let &CodeContext {
        skip,
        answers: ref answer_indices,
        prose_color,
        wrap,
        ..
    } = context;
    let mut in_code = code_groups::mark_all(&mut out[..end], terminal_lines, context);
    let text = text_rows::find(&out[..end], terminal_lines, context);

    let mut run = CodeRunState::default();
    let mut prose = prose_row::ProseGroups::default();
    let mut hook = hook_output::HookOutput::default();

    for i in 0..end {
        if text.breaks.contains(&i) {
            run.flush(&mut out, &mut in_code);
        }
        // A rule of a program decided about the row before this pass.
        if in_code.contains(&i) || text.rows.contains(&i) {
            run.flush(&mut out, &mut in_code);
            continue;
        }
        let is_answer = answer_indices.contains(&i);
        let marker_prefix = is_answer.then(|| agent_marker_prefix_len(&out[i])).flatten();
        if let Some(marker_len) = marker_prefix {
            hook.end();
            run.flush(&mut out, &mut in_code);
            if let Some(item) = classify_marker_code_line(i, &out[i], marker_len, &terminal_lines[i], skip, prose_color)
            {
                run.items.push(item);
                run.block_indent = Some(2);
            }
            continue;
        }

        let line = &out[i];
        let body = line.trim_start_matches(' ');
        let line_indent = line.len() - body.len();
        let Some(head) = body.chars().next() else {
            hook.end();
            if run.last_is_answer() && (run.can_bridge_blank() || run.is_candidate_start()) {
                run.pending_blanks.push(i);
            } else {
                run.flush(&mut out, &mut in_code);
            }
            continue;
        };

        if hook.owns(&out, i, body, line_indent) {
            run.flush(&mut out, &mut in_code);
            continue;
        }

        let reserved = is_reserved_head(head, body);
        let in_expression = reserved
            && run.follows_colored_answer()
            && is_answer
            && prose_row::continues_expression(body, &terminal_lines[i], prose_color);
        if body.len() == line.len()
            || skip.contains(&i)
            || (reserved && !in_expression && !text.code.contains(&i))
            || trim_spaces(line).ends_with("(ctrl+o to expand)")
        {
            run.flush(&mut out, &mut in_code);
            continue;
        }

        let is_below_code = run.last_idx().is_some_and(|prev| prev + 1 == i);
        if !is_below_code && wrap.is_wrapped(i) {
            run.flush(&mut out, &mut in_code);
            continue;
        }

        let summary = if terminal_lines[i].has_ansi() {
            let s = inspect_line_runs(&terminal_lines[i], 260, prose_color);
            if s.is_full_row_band {
                run.flush(&mut out, &mut in_code);
                continue;
            }
            Some(s)
        } else {
            None
        };
        let context = prose_row::Context {
            is_below_code,
            touches_code: is_below_code && run.pending_blanks.is_empty(),
            prose_color,
        };
        if (!is_below_code && is_answer && prose_row::has_action_links(&terminal_lines[i], line_indent))
            || prose.is_prose_row(i, &out, terminal_lines, wrap, context)
        {
            run.flush(&mut out, &mut in_code);
            continue;
        }
        run.push_indented(i, line_indent, is_answer, summary.as_ref(), &mut out, &mut in_code);
    }
    run.flush(&mut out, &mut in_code);
    indented::mark_examples(
        &mut out[..end],
        terminal_lines,
        answer_indices,
        prose_color,
        &mut in_code,
    );
    (out, in_code)
}

struct ProvisionalColorInfo {
    color: TerminalColor,
    locked: bool,
    all_default_fg: bool,
}

fn provisional_prose_color_info(body: &[AnswerLine], terminal_lines: &[TerminalLine]) -> ProvisionalColorInfo {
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
    let has_default = counts.contains_key(&TerminalColor::DefaultForeground);
    let color = preferred_prose_color(&counts).unwrap_or(TerminalColor::DefaultForeground);
    ProvisionalColorInfo {
        color,
        locked: has_default || taken >= 40,
        all_default_fg: counts.is_empty() || (has_default && counts.len() == 1),
    }
}

struct ProseColorLockInfo {
    locked: bool,
    all_default_fg: bool,
}

fn resolve_prose_colors_info(
    body: &[AnswerLine],
    terminal_lines: &[TerminalLine],
) -> (LayoutColors, ProseColorLockInfo) {
    let plain: Vec<&AnswerLine> = body.iter().filter(|a| !a.quoted).collect();
    let quoted: Vec<&AnswerLine> = body.iter().filter(|a| a.quoted).collect();
    let mut quote_colors: HashMap<usize, TerminalColor> = HashMap::new();
    let mut group: Vec<&AnswerLine> = Vec::new();

    let flush_quote = |group: &mut Vec<&AnswerLine>, map: &mut HashMap<usize, TerminalColor>| {
        if let Some(color) = prose_color(group, terminal_lines).0 {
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

    let (plain_color, plain_lock) = prose_color(&plain, terminal_lines);
    let prose = plain_color.or_else(|| prose_color(&quoted, terminal_lines).0);
    (
        LayoutColors {
            prose,
            quotes: quote_colors,
            linked_tables: HashMap::new(),
            wrap: WrapInfo::default(),
        },
        plain_lock,
    )
}

fn prose_color(
    answers: &[&AnswerLine],
    terminal_lines: &[TerminalLine],
) -> (Option<TerminalColor>, ProseColorLockInfo) {
    let mut long_colors: Vec<TerminalColor> = Vec::new();
    let mut long_seen = 0usize;
    for answer in answers.iter().filter(|a| a.text.chars().count() >= 40).take(40) {
        long_seen += 1;
        let Some(color) = preferred_prose_color(&word_starts(answer, &terminal_lines[answer.index], false, None))
        else {
            continue;
        };
        if color == TerminalColor::DefaultForeground {
            return (
                Some(color),
                ProseColorLockInfo {
                    locked: true,
                    all_default_fg: long_colors.is_empty(),
                },
            );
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
            return (
                Some(color),
                ProseColorLockInfo {
                    locked: long_seen >= 40,
                    all_default_fg: false,
                },
            );
        }
    }

    let mut counts: HashMap<TerminalColor, usize> = HashMap::new();
    for answer in answers.iter().filter(|a| a.text.chars().count() < 40) {
        for (color, count) in word_starts(answer, &terminal_lines[answer.index], false, Some(260)) {
            *counts.entry(color).or_insert(0) += count;
        }
    }
    let short_color = preferred_prose_color(&counts);
    let all_default_fg =
        counts.is_empty() || (counts.len() == 1 && counts.contains_key(&TerminalColor::DefaultForeground));
    (
        short_color,
        ProseColorLockInfo {
            locked: false,
            all_default_fg,
        },
    )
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

pub(in crate::reader) const COLLAPSED_TOOL_VERBS: &[&str] = &[
    "Analyzed",
    "Analyzing",
    "Called",
    "Calling",
    "Checked",
    "Checking",
    "Created",
    "Creating",
    "Deleted",
    "Deleting",
    "Edited",
    "Editing",
    "Explored",
    "Exploring",
    "Fetched",
    "Fetching",
    "Finding",
    "Found",
    "Listed",
    "Listing",
    "Patched",
    "Patching",
    "Ran",
    "Read",
    "Reading",
    "Running",
    "Searched",
    "Searching",
    "Updated",
    "Updating",
    "Viewed",
    "Viewing",
    "Waited",
    "Waiting",
    "Writing",
    "Wrote",
];

/// Detect a collapsed one-line tool summary such as `Read 1 file (ctrl+o to expand)`.
#[must_use]
pub(crate) fn collapsed_tool(plain: &str) -> Option<(String, String)> {
    let t = trim_spaces(plain);
    let body = trim_spaces(t.strip_suffix("(ctrl+o to expand)")?);
    if t.starts_with(['…', '+']) {
        return None;
    }
    if let Some(calls) = body.strip_prefix("Did not run ") {
        let counts = calls.starts_with(char::is_numeric);
        return counts.then(|| ("Did not run".to_owned(), calls.to_owned()));
    }
    let mut parts = body.splitn(2, ' ');
    let name = parts.next()?.trim();
    let is_tool_head = COLLAPSED_TOOL_VERBS.contains(&name) || crate::reader::claude::is_known_tool_name(name);
    if !is_tool_head {
        return None;
    }
    let arg = parts.next().map_or_else(String::new, str::to_owned);
    Some((name.to_owned(), arg))
}
