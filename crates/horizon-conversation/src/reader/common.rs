//! Shared line classification, active-block assembly, and normalization helpers
//! used across conversation readers.

use super::input::{ReaderLimits, TerminalColor, TerminalLine, advance_escape, clamp_utf8};
use super::layout::tables::clamp_pipe_table_columns;
use super::layout::{CODE_MARK, LayoutColors, QUOTE_BAR, TABLE_RULE};
use super::program_notices::{strip_program_key_hint_plain_and_raw, strip_program_key_hint_suffix};
use super::raw::{RawBlockContent, RawParagraph};
pub(crate) use super::wrap::update_fence;
use super::wrap::{WrapInfo, is_pipe_table_row, is_standalone};

/// Maximum number of characters kept in a tool argument preview before `…`.
pub(crate) const MAX_TOOL_ARGUMENT_CHARS: usize = 60;

/// Spinner frames emitted on transient activity status lines.
pub(crate) const STATUS_GLYPHS: &[&str] = &["·", "✢", "✳", "✶", "✻", "✽", "*"];

/// Trim horizontal whitespace (spaces, tabs, non-breaking spaces) from both ends.
#[must_use]
pub(crate) fn trim_spaces(s: &str) -> &str {
    s.trim_matches(|ch: char| {
        ch == ' ' || ch == '\t' || ch == '\u{00A0}' || (ch.is_whitespace() && ch != '\n' && ch != '\r')
    })
}

/// Trim trailing horizontal whitespace and carriage returns.
#[must_use]
pub(crate) fn trim_right(s: &str) -> String {
    s.trim_end_matches([' ', '\t', '\r', '\u{00A0}']).to_owned()
}

/// Remove up to `max_count` leading ASCII spaces.
#[must_use]
pub(crate) fn strip_left(s: &str, max_count: usize) -> &str {
    let mut count = 0;
    let bytes = s.as_bytes();
    while count < max_count && count < bytes.len() && bytes[count] == b' ' {
        count += 1;
    }
    &s[count..]
}

/// Specification of a leading border, rail, band, or marker prefix to remove
/// at a single visible cut position shared by plain and raw line forms.
#[derive(Clone, Copy, Debug)]
pub(crate) enum PrefixKind<'a> {
    /// Fixed number of leading padding spaces (such as a full-row band or
    /// result continuation indent).
    Padding { max_spaces: usize },
    /// Leading indent + border, rail, or hook glyph + fixed padding spaces.
    Marker {
        max_indent: usize,
        glyphs: &'a [char],
        require_space_after_glyph: bool,
        max_padding: usize,
    },
}

/// Single cut position returned by [`cut_line_prefix`].
///
/// Both the plain text (`body == &plain[cut..]`) and the raw ANSI line
/// (`strip_raw_prefix_matching(raw, &plain[..cut])`) are sliced at `cut`,
/// keeping relative indentation beyond the fixed prefix intact and identical
/// across both forms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PrefixCut<'a> {
    /// Byte offset in `plain` where the remaining body begins.
    pub cut: usize,
    /// Remaining slice `&plain[cut..]`.
    pub body: &'a str,
}

impl<'a> PrefixCut<'a> {
    /// Slice the plain and raw forms of a line at the exact same visible prefix.
    #[must_use]
    pub fn split_plain_and_raw(&self, plain: &str, terminal_line: &TerminalLine, skip_raw: bool) -> (&'a str, String) {
        let raw = if skip_raw {
            String::new()
        } else {
            strip_raw_prefix_matching(terminal_line.raw(), &plain[..self.cut])
        };
        (self.body, raw)
    }
}

/// Remove a rail, band, border, or marker prefix from `plain` and return the
/// single cut position to use for both the plain and raw forms of the line.
#[must_use]
pub(crate) fn cut_line_prefix<'a>(plain: &'a str, kind: PrefixKind<'_>) -> Option<PrefixCut<'a>> {
    match kind {
        PrefixKind::Padding { max_spaces } => {
            let body = strip_left(plain, max_spaces);
            let cut = plain.len() - body.len();
            Some(PrefixCut { cut, body })
        }
        PrefixKind::Marker {
            max_indent,
            glyphs,
            require_space_after_glyph,
            max_padding,
        } => {
            let indent = plain.bytes().take_while(|&b| b == b' ').count();
            if indent > max_indent {
                return None;
            }
            let after_indent = &plain[indent..];
            let first = after_indent.chars().next()?;
            if !glyphs.contains(&first) {
                return None;
            }
            let after_glyph = &after_indent[first.len_utf8()..];
            if require_space_after_glyph && !after_glyph.is_empty() && !after_glyph.starts_with(' ') {
                return None;
            }
            let body = strip_left(after_glyph, max_padding);
            let cut = plain.len() - body.len();
            Some(PrefixCut { cut, body })
        }
    }
}

/// Trim and truncate a tool argument to [`MAX_TOOL_ARGUMENT_CHARS`] characters plus `…`.
#[must_use]
pub(crate) fn truncate_argument(arg: &str) -> String {
    let trimmed = trim_spaces(arg);
    if trimmed.chars().count() > MAX_TOOL_ARGUMENT_CHARS {
        let mut out: String = trimmed.chars().take(MAX_TOOL_ARGUMENT_CHARS).collect();
        out.push('…');
        out
    } else {
        trimmed.to_owned()
    }
}

/// Return `true` when `plain` is a horizontal terminal rule/border line.
#[must_use]
pub(crate) fn is_border(plain: &str) -> bool {
    if plain.len() < 8 || (!plain.contains('\u{2500}') && !plain.contains('\u{2501}')) {
        return false;
    }
    let t = trim_spaces(plain);
    if t.chars().count() < 8 {
        return false;
    }
    let is_rule = |ch: char| ch == '\u{2500}' || ch == '\u{2501}';
    let mut rule_count = 0usize;
    let mut all_rule_or_space = true;
    for ch in t.chars() {
        if is_rule(ch) {
            rule_count += 1;
        } else if ch != ' ' && ch != '\u{00A0}' && ch != '\t' {
            all_rule_or_space = false;
        }
    }
    if rule_count == 0 {
        return false;
    }
    if all_rule_or_space {
        return rule_count >= 8;
    }

    let chars: Vec<char> = t.chars().collect();
    let mut lead_rule = 0usize;
    while lead_rule < chars.len() && is_rule(chars[lead_rule]) {
        lead_rule += 1;
    }
    let mut tail_rule = 0usize;
    let mut tail_start = chars.len();
    while tail_start > lead_rule && is_rule(chars[tail_start - 1]) {
        tail_rule += 1;
        tail_start -= 1;
    }
    if lead_rule + tail_rule < 8 {
        return false;
    }
    let middle_raw: String = chars[lead_rule..tail_start].iter().collect();
    let middle = trim_spaces(&middle_raw);
    let middle_len = middle.chars().count();
    if middle.is_empty() || middle_len > 48 {
        return false;
    }
    if middle.chars().any(|ch| ('\u{2500}'..='\u{257F}').contains(&ch)) {
        return false;
    }
    if lead_rule >= 1 && tail_rule >= 1 {
        return lead_rule.max(tail_rule) >= 4;
    }
    if middle_len > 32 || middle.contains(". ") || middle.contains(", ") {
        return false;
    }
    let Some(first) = middle.chars().next() else {
        return false;
    };
    let head_str = first.to_string();
    !["❯", "●", "⏺", "⎿", "|", "-"].contains(&head_str.as_str()) && !STATUS_GLYPHS.contains(&head_str.as_str())
}

/// Return `true` when `plain` is an empty prompt line (`❯` or `>`).
#[must_use]
pub(crate) fn is_empty_prompt_line(plain: &str) -> bool {
    let t = trim_spaces(plain);
    t == "❯" || t == ">"
}

/// Return `true` when `plain` is a footer shortcut or mode hint line.
#[must_use]
pub(crate) fn is_hint_line(plain: &str, has_marker: bool) -> bool {
    if has_marker {
        return false;
    }
    let t = trim_spaces(plain);
    if t.is_empty() {
        return false;
    }
    if t.starts_with("⏵⏵ ") || t.starts_with("⏸ ") {
        return true;
    }
    let lower = t.to_lowercase();
    if lower.starts_with("esc to interrupt") || lower.contains("· esc to interrupt") {
        return true;
    }
    lower.contains("? for shortcuts")
        || lower.contains("shift+tab to cycle")
        || lower.contains("context left until auto-compact")
        || lower.contains("ctrl+c again to exit")
}

/// Return `true` when `trimmed` belongs to a startup banner.
#[must_use]
pub(crate) fn is_banner_line(trimmed: &str) -> bool {
    if (trimmed.starts_with('/') || trimmed.starts_with("~/")) && !trimmed.contains(' ') {
        return true;
    }
    if trimmed.chars().any(|ch| ('\u{2580}'..='\u{259F}').contains(&ch)) {
        return true;
    }
    let lower = trimmed.to_lowercase();
    [
        "claude code",
        "welcome to claude",
        "tips for getting started",
        "/help for help",
        "openai codex",
        "claude max",
        "claude pro",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Skip startup banner lines and boxed headers before the first conversation marker.
#[must_use]
pub(crate) fn skip_leading_banner<F>(lines: &[String], end: usize, is_marker: F) -> usize
where
    F: Fn(&str) -> bool,
{
    let mut cur = (0..end).find(|&i| !lines[i].is_empty()).unwrap_or(end);
    let first_marker = (cur..end).find(|&i| is_marker(&lines[i])).unwrap_or(end);
    while cur < first_marker {
        let trimmed = trim_spaces(&lines[cur]);
        if trimmed.is_empty() || is_banner_line(trimmed) || trimmed.to_lowercase().starts_with("tip:") {
            cur += 1;
        } else if (trimmed.starts_with('╭') || trimmed.starts_with('┌'))
            && let Some(close) = find_box_close(lines, cur + 1, first_marker)
        {
            cur = close + 1;
        } else {
            break;
        }
    }
    cur
}

fn find_box_close(lines: &[String], start: usize, end: usize) -> Option<usize> {
    for (i, line) in lines.iter().enumerate().take(end).skip(start) {
        let t = trim_spaces(line);
        if t.starts_with('╰') || t.starts_with('└') {
            return Some(i);
        }
        if !t.is_empty() && !t.starts_with('│') {
            return None;
        }
    }
    None
}

/// Strip startup banners that reappear mid-history (for example after a full
/// screen redraw or agent restart) so they never turn into agent prose.
///
/// Returns the line index where an unclosed code fence opened if the fence
/// stayed open through `body_end`.
pub(crate) fn strip_embedded_banners(lines: &mut [String], body_end: usize, wrap: &WrapInfo) -> Option<usize> {
    let mut open_fence_start: Option<usize> = None;
    let mut idx = 0;
    while idx < body_end {
        let trimmed = trim_spaces(&lines[idx]);
        if !wrap.is_wrapped(idx) && (trimmed.starts_with("```") || trimmed.starts_with("~~~")) {
            open_fence_start = if open_fence_start.is_some() { None } else { Some(idx) };
            idx += 1;
            continue;
        }
        if open_fence_start.is_some() || trimmed.is_empty() || starts_with_conversation_marker(trimmed) {
            idx += 1;
            continue;
        }
        if (trimmed.starts_with('╭') || trimmed.starts_with('┌'))
            && let Some(close) = find_box_close(lines, idx + 1, body_end)
            && ((idx + 1)..close).any(|j| is_embedded_banner_header(trim_spaces(&lines[j])))
        {
            for line in &mut lines[idx..=close] {
                line.clear();
            }
            idx = close + 1;
            continue;
        }
        if is_embedded_banner_header(trimmed) {
            lines[idx].clear();
            idx += 1;
            while idx < body_end {
                let next = trim_spaces(&lines[idx]);
                if next.is_empty() || starts_with_conversation_marker(next) {
                    break;
                }
                if is_banner_line(next) || next.to_lowercase().starts_with("tip:") {
                    lines[idx].clear();
                    idx += 1;
                } else {
                    break;
                }
            }
            continue;
        }
        idx += 1;
    }
    open_fence_start
}

fn starts_with_conversation_marker(trimmed: &str) -> bool {
    trimmed.starts_with("● ")
        || trimmed.starts_with("⏺ ")
        || trimmed.starts_with("• ")
        || trimmed.starts_with("❯ ")
        || trimmed.starts_with("› ")
        || trimmed.starts_with('⎿')
}

fn is_embedded_banner_header(trimmed: &str) -> bool {
    let inner = trimmed
        .trim_start_matches(['│', '┃', ' '])
        .trim_end_matches(['│', '┃', ' ']);
    if inner.is_empty() {
        return false;
    }
    let lower = inner.to_lowercase();
    lower.starts_with("welcome to claude")
        || lower.starts_with("✻ welcome to claude")
        || lower.starts_with("claude code v")
        || lower.starts_with(">_ openai codex")
        || lower == "openai codex"
        || lower.contains("/help for help")
        || lower.starts_with("tips for getting started")
        || (inner.chars().any(|ch| ('\u{2580}'..='\u{259F}').contains(&ch)) && lower.contains("claude code"))
}

/// Parse a `ToolName(argument)` invocation header, returning `(name, arg, closed)`.
#[must_use]
pub(crate) fn parse_tool_call(text: &str) -> Option<(String, String, bool)> {
    let trimmed = trim_spaces(text);
    let open = trimmed.find('(')?;
    if open == 0 {
        return None;
    }
    let name = &trimmed[..open];
    let first = name.chars().next()?;
    if !first.is_alphabetic()
        || !name
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.' | ':'))
    {
        return None;
    }
    let rest = &trimmed[open + 1..];
    if let Some(without_close) = rest.strip_suffix(')') {
        Some((name.to_owned(), without_close.to_owned(), true))
    } else {
        Some((name.to_owned(), rest.to_owned(), false))
    }
}

/// Parse a spinner status line such as `✻ Reading files…` or `✳ Worked for 12s`.
#[must_use]
pub(crate) fn parse_status(plain: &str) -> Option<(String, String)> {
    let symbol = STATUS_GLYPHS
        .iter()
        .copied()
        .find(|glyph| plain.starts_with(glyph) && plain[glyph.len()..].starts_with(' '))?;
    let trimmed = trim_spaces(&plain[symbol.len() + 1..]);
    let words: Vec<&str> = trimmed.split(' ').filter(|w| !w.is_empty()).collect();
    let first = words.first()?;
    if !first.chars().any(char::is_alphabetic) {
        return None;
    }
    let is_status = has_ellipsis_word(trimmed) || (words.len() >= 2 && words[1].eq_ignore_ascii_case("for"));
    if is_status {
        Some((symbol.to_owned(), trimmed.to_owned()))
    } else {
        None
    }
}

/// Return `true` when any of the first six words ends with `…` or `...`.
#[must_use]
pub(crate) fn has_ellipsis_word(text: &str) -> bool {
    text.split(' ')
        .filter(|w| !w.is_empty())
        .take(6)
        .any(|w| w.ends_with('…') || w.ends_with("..."))
}

/// Strip `visible_prefix` from the start of `raw` while preserving any
/// interleaved ANSI escape sequences.
///
/// The caller derives `visible_prefix` from the plain form of the same line,
/// guaranteeing that plain and raw are always cut at the exact same visible
/// position and that a marker glyph in the middle of content is never stripped.
#[must_use]
pub(crate) fn strip_raw_prefix_matching(raw: &str, visible_prefix: &str) -> String {
    if visible_prefix.is_empty() {
        return trim_right(raw);
    }
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut idx = 0usize;
    let mut col = 0usize;
    let mut prefix = visible_prefix.chars().peekable();

    while prefix.peek().is_some() && idx < bytes.len() {
        if bytes[idx] == 0x1B {
            let next = advance_escape(raw, idx);
            out.push_str(&raw[idx..next]);
            idx = next;
            continue;
        }
        let Some(ch) = raw[idx..].chars().next() else {
            break;
        };
        let v = ch as u32;
        if v == 0x09 {
            let tab_width = 8 - (col % 8);
            let mut remaining = tab_width;
            while remaining > 0 && prefix.peek() == Some(&' ') {
                prefix.next();
                remaining -= 1;
            }
            col += tab_width;
            idx += 1;
            if remaining > 0 {
                for _ in 0..remaining {
                    out.push(' ');
                }
                break;
            }
            continue;
        }
        if v < 0x20 || (0x7F..0xA0).contains(&v) {
            idx += ch.len_utf8();
            continue;
        }
        if prefix.peek() == Some(&ch) {
            prefix.next();
            idx += ch.len_utf8();
            col += 1;
        } else {
            break;
        }
    }
    out.push_str(&raw[idx..]);
    trim_right(&out)
}

/// Classification of a local CLI slash-command echo (`❯ /model`, `❯ /config`,
/// etc.) that produces a local result row rather than an agent turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LocalCommandEcho {
    /// Local command with inline arguments (e.g. `❯ /model haiku`,
    /// `❯ /effort high`, `❯ /model o4-mini --reasoning=high`).
    WithArgs,
    /// Bare local overlay command (e.g. `❯ /model`, `❯ /effort`, `❯ /config`,
    /// `❯ /status`) that is only hidden when paired with its immediate local
    /// result row.
    BareOverlay,
}

/// Local slash commands that accept inline arguments.
///
/// Recorded in real Claude Code 2.1.340 captures: `/model <arg>`.
/// Inferred: `/effort <arg>`, `/model <arg> --reasoning=<level>`.
const LOCAL_ARG_COMMANDS: &[&str] = &["/model ", "/effort "];

/// Bare local slash commands that open a TUI overlay and emit a local result
/// row on close.
///
/// Recorded in real Claude Code 2.1.340 captures: `/model`, `/effort`,
/// `/config`, `/status`.
/// Inferred: `/rewind`, `/usage`, `/stats`, `/permissions`, `/mcp`, `/help`.
pub(crate) const LOCAL_BARE_OVERLAY_COMMANDS: &[&str] = &[
    "/model",
    "/effort",
    "/status",
    "/config",
    "/rewind",
    "/usage",
    "/stats",
    "/permissions",
    "/mcp",
    "/help",
];

/// Result prefixes printed on `⎿` rows by local model/effort commands.
///
/// Recorded in real Claude Code 2.1.340 captures: `Set model to `, `Kept model as `.
/// Inferred: `Set effort level to ` (Claude Code `/effort`), `Model changed to `,
/// `Model set to ` (non-Claude agent CLIs).
pub(crate) const LOCAL_COMMAND_MODEL_RESULT_PREFIXES: &[&str] = &[
    "Set model to ",
    "Kept model as ",
    "Set effort level to ",
    "Model changed to ",
    "Model set to ",
];

fn is_local_echo_marker(ch: char) -> bool {
    matches!(ch, '❯' | '›' | '>' | '⎿' | '•' | '●' | '⏺' | '└' | '│' | '┃')
}

fn local_echo_body(line: &str) -> &str {
    line.trim_start_matches(|ch: char| ch == ' ' || ch == '\u{00A0}' || is_local_echo_marker(ch))
}

fn starts_with_local_echo_marker(line: &str) -> bool {
    trim_spaces(line).chars().next().is_some_and(is_local_echo_marker)
}

/// Classify `line` as a local slash-command echo using the single shared
/// command set for paired echo hiding and orphan detection.
#[must_use]
pub(crate) fn classify_local_command_echo(line: &str) -> Option<LocalCommandEcho> {
    let trimmed = trim_spaces(line);
    if !trimmed.chars().next().is_some_and(|ch| matches!(ch, '❯' | '›' | '>')) {
        return None;
    }
    let text = local_echo_body(trimmed);
    if LOCAL_BARE_OVERLAY_COMMANDS.contains(&text) {
        return Some(LocalCommandEcho::BareOverlay);
    }
    let &cmd = LOCAL_ARG_COMMANDS.iter().find(|&&c| text.starts_with(c))?;
    let words: Vec<&str> = text[cmd.len()..].split(' ').filter(|w| !w.is_empty()).collect();
    if words.len() == 1 || (words.len() == 2 && cmd == "/model " && words[1].starts_with("--reasoning=")) {
        Some(LocalCommandEcho::WithArgs)
    } else {
        None
    }
}

/// Return the matching local model/effort result prefix when `body` begins
/// with one of [`LOCAL_COMMAND_MODEL_RESULT_PREFIXES`].
#[must_use]
pub(crate) fn match_local_command_model_result_prefix(body: &str) -> Option<&'static str> {
    LOCAL_COMMAND_MODEL_RESULT_PREFIXES
        .iter()
        .copied()
        .find(|p| body.starts_with(p))
}

/// Return `true` when `line` is a local command confirmation or overlay
/// dismissal result row (`Set model to ...`, `Kept model as ...`,
/// `Set effort level to ...`, or `⎿ ... dialog dismissed`).
#[must_use]
pub(crate) fn is_local_command_result_line(line: &str) -> bool {
    let trimmed = trim_spaces(line);
    let body = local_echo_body(trimmed);
    if match_local_command_model_result_prefix(body).is_some() {
        return true;
    }
    trimmed.starts_with('⎿') && body.to_lowercase().ends_with("dialog dismissed")
}

/// Blank `/model`, `/effort`, and dismissed overlay command echoes along with
/// their immediate confirmation or dismissal result lines in `plain[..end]`.
///
/// Returns the earliest command line index near `end` whose pairing or
/// indented continuation could still be affected by newly appended lines.
pub(crate) fn hide_model_command_echoes(plain: &mut [String], end: usize, wrap: &WrapInfo) -> Option<usize> {
    hide_local_command_echoes_range(plain, 0, end, wrap)
}

/// Blank paired local command echoes and their immediate result rows in
/// `plain[start..end]`, skipping lines inside fenced code blocks.
///
/// Returns the earliest command line index near `end` whose pairing or
/// indented continuation could still be affected by newly appended lines.
pub(crate) fn hide_local_command_echoes_range(
    plain: &mut [String],
    start: usize,
    end: usize,
    wrap: &WrapInfo,
) -> Option<usize> {
    let mut in_fence: Option<(char, usize)> = None;
    let mut pending_tail_idx: Option<usize> = None;
    let mut row = start;
    while row < end {
        let fence_before = in_fence;
        if !wrap.is_wrapped(row) {
            update_fence(&mut in_fence, trim_spaces(&plain[row]));
        }
        if in_fence != fence_before || in_fence.is_some() {
            row += 1;
            continue;
        }
        let Some(cmd_kind) = classify_local_command_echo(&plain[row]) else {
            row += 1;
            continue;
        };
        let search_start = row + 1;
        let search_end = end.min(search_start + 2);
        let answer_row = (search_start..search_end)
            .find(|&i| !plain[i].is_empty())
            .filter(|&i| is_local_command_result_line(&plain[i]));

        if matches!(cmd_kind, LocalCommandEcho::BareOverlay) && answer_row.is_none() {
            if search_start + 2 > end {
                pending_tail_idx = Some(pending_tail_idx.map_or(row, |cur| cur.min(row)));
            }
            row += 1;
            continue;
        }

        plain[row].clear();
        let cmd_row = row;
        row = search_start;
        let Some(answer_row) = answer_row else {
            if search_start + 2 > end {
                pending_tail_idx = Some(pending_tail_idx.map_or(cmd_row, |cur| cur.min(cmd_row)));
            }
            continue;
        };
        let indent = plain[answer_row].bytes().take_while(|&b| b == b' ').count();
        plain[answer_row].clear();
        row = answer_row + 1;
        while row < end
            && plain[row].bytes().take_while(|&b| b == b' ').count() > indent
            && !starts_with_local_echo_marker(&plain[row])
        {
            plain[row].clear();
            row += 1;
        }
        if row >= end {
            pending_tail_idx = Some(pending_tail_idx.map_or(cmd_row, |cur| cur.min(cmd_row)));
        }
    }
    pending_tail_idx
}

/// Callback receiving cleaned non-person prose lines during dry-run layout passes.
pub(crate) type ContinuationSink<'a> = &'a mut dyn FnMut(&str, bool);

/// In-progress block being assembled while scanning terminal lines.
pub(crate) enum ActiveBlock {
    Prose {
        is_person: bool,
        paragraphs: Vec<RawParagraph>,
        new_para: bool,
        last_table: bool,
        table_rows: usize,
        last_len: usize,
        in_fence: Option<(char, usize)>,
    },
    PreMarker(Vec<RawParagraph>),
    Tool {
        name: String,
        arg: String,
        closed: bool,
    },
    Result {
        plain: Vec<String>,
        raw: Vec<String>,
    },
}

impl ActiveBlock {
    #[must_use]
    pub const fn is_result(&self) -> bool {
        matches!(self, Self::Result { .. })
    }

    #[must_use]
    pub const fn is_in_fence(&self) -> bool {
        matches!(self, Self::Prose { in_fence: Some(_), .. })
    }

    #[must_use]
    pub const fn is_tool_or_result(&self) -> bool {
        matches!(self, Self::Tool { .. } | Self::Result { .. })
    }

    #[must_use]
    pub fn can_wrap_prose(&self) -> bool {
        matches!(
            self,
            Self::Prose {
                new_para: false,
                last_table: false,
                in_fence: None,
                paragraphs,
                ..
            } if !paragraphs.last().is_some_and(|p| p.text.starts_with(CODE_MARK))
        )
    }

    #[must_use]
    pub fn last_is_quoted(&self) -> bool {
        matches!(
            self,
            Self::Prose { paragraphs, .. } if paragraphs.last().is_some_and(|p| p.text.starts_with(QUOTE_BAR))
        )
    }

    pub fn append_blank(&mut self) {
        match self {
            Self::Prose { new_para, .. } => {
                *new_para = true;
            }
            Self::PreMarker(lines) => {
                if lines.len() < ReaderLimits::MAX_PARAGRAPHS_PER_BLOCK {
                    lines.push(RawParagraph::plain(""));
                }
            }
            Self::Result { plain, raw } => {
                if plain.len() < ReaderLimits::MAX_RESULT_LINES {
                    plain.push(String::new());
                    raw.push(String::new());
                }
            }
            Self::Tool { .. } => {}
        }
    }

    pub fn append_result(&mut self, plain_line: &str, raw_line: &str) {
        if let Self::Result { plain, raw } = self
            && plain.len() < ReaderLimits::MAX_RESULT_LINES
        {
            plain.push(clamp_utf8(plain_line, ReaderLimits::MAX_TEXT_BYTES).to_owned());
            raw.push(clamp_utf8(raw_line, ReaderLimits::MAX_TEXT_BYTES).to_owned());
        }
    }

    pub fn append_prose(
        &mut self,
        line: &str,
        terminal_line: Option<&TerminalLine>,
        quoted: bool,
        is_wrapped: bool,
        reference: Option<TerminalColor>,
        table: Option<&RawParagraph>,
    ) {
        let Self::Prose {
            is_person,
            paragraphs,
            new_para,
            last_table,
            table_rows,
            last_len,
            in_fence,
        } = self
        else {
            return;
        };

        let raw_text = if *is_person {
            line.strip_prefix(CODE_MARK).unwrap_or(line)
        } else {
            line
        };
        let was_in_fence = in_fence.is_some();
        if !quoted && !is_wrapped {
            update_fence(in_fence, raw_text.strip_prefix(CODE_MARK).unwrap_or(raw_text));
        }
        if quoted && raw_text.is_empty() {
            *new_para = true;
            *last_table = false;
            *table_rows = 0;
            *last_len = 0;
            return;
        }
        if raw_text.is_empty() {
            return;
        }

        let is_table = !*is_person && !is_wrapped && !quoted && is_pipe_table_row(raw_text);
        let bounded_table = if is_table && table.is_none() {
            clamp_pipe_table_columns(raw_text)
        } else {
            std::borrow::Cow::Borrowed(raw_text)
        };
        let text = bounded_table.as_ref();

        let last_quoted = paragraphs.last().is_some_and(|p| p.text.starts_with(QUOTE_BAR));
        let last_code = paragraphs.last().is_some_and(|p| p.text.starts_with(CODE_MARK));
        let cur_code = !is_wrapped && text.starts_with(CODE_MARK);
        let start_new = *new_para || (quoted != last_quoted) || (cur_code != last_code) || (is_table != *last_table);

        if paragraphs.is_empty() || start_new {
            *table_rows = usize::from(is_table && text != TABLE_RULE);
            if paragraphs.len() < ReaderLimits::MAX_PARAGRAPHS_PER_BLOCK {
                let para = table.cloned().unwrap_or_else(|| {
                    RawParagraph::new_with_kind(
                        text,
                        terminal_line,
                        quoted,
                        is_table,
                        if *is_person { None } else { reference },
                    )
                });
                paragraphs.push(para);
            }
        } else if let Some(last) = paragraphs.last_mut() {
            if is_table {
                if *table_rows >= ReaderLimits::MAX_TABLE_ROWS {
                    return;
                }
                if text != TABLE_RULE {
                    *table_rows += 1;
                }
            }
            let ends_sent = last.text.chars().last().is_some_and(|ch| matches!(ch, '.' | '!' | '?'));
            let prev_is_dash = *last_len == 1 && last.text.ends_with('-');
            let hard_break = quoted && *last_len < 50;
            let use_newline = !prev_is_dash
                && (was_in_fence
                    || in_fence.is_some()
                    || *last_table
                    || (!is_wrapped && (is_standalone(text) || hard_break || (ends_sent && *last_len < 72))));
            let continuation = table.cloned().unwrap_or_else(|| {
                RawParagraph::new_with_kind(text, terminal_line, false, is_table, last.prose_color())
            });
            last.append(continuation, if use_newline { "\n" } else { " " });
        }

        *new_para = false;
        *last_table = is_table;
        *last_len = text.chars().count();
    }

    pub fn append_continuation(
        &mut self,
        plain: &str,
        terminal_line: &TerminalLine,
        colors: &LayoutColors,
        index: usize,
        mut on_answer: Option<ContinuationSink<'_>>,
    ) {
        match self {
            Self::Prose { is_person, .. } => {
                let is_person = *is_person;
                let is_wrapped = self.can_wrap_prose() && colors.wrap.is_wrapped(index);
                let allow_quote = !is_wrapped || self.last_is_quoted();
                let mut trimmed = trim_spaces(strip_left(plain, 2));
                let quoted = allow_quote && trimmed.starts_with(QUOTE_BAR);
                if quoted {
                    trimmed = trim_spaces(&trimmed[QUOTE_BAR.len_utf8()..]);
                }
                let is_table = !is_person && !is_wrapped && !quoted && is_pipe_table_row(trimmed);
                if !is_person
                    && let Some(sink) = on_answer.as_deref_mut()
                    && !trimmed.is_empty()
                    && !is_table
                {
                    sink(trimmed, quoted);
                }
                let line_for_para = if on_answer.is_none() { Some(terminal_line) } else { None };
                self.append_prose(
                    trimmed,
                    line_for_para,
                    quoted,
                    is_wrapped,
                    colors.reference(index, quoted),
                    colors.linked_tables.get(&index),
                );
            }
            Self::PreMarker(lines) => {
                if lines.len() < ReaderLimits::MAX_PARAGRAPHS_PER_BLOCK {
                    let line_for_para = if on_answer.is_none() { Some(terminal_line) } else { None };
                    lines.push(RawParagraph::new(plain, line_for_para, false, None));
                }
            }
            Self::Tool { arg, closed, .. } => {
                if *closed {
                    return;
                }
                let mut part = trim_spaces(plain);
                if let Some(stripped) = part.strip_suffix(')') {
                    part = stripped;
                    *closed = true;
                }
                if !part.is_empty() && arg.len() < ReaderLimits::MAX_TEXT_BYTES {
                    if !arg.is_empty() {
                        arg.push(' ');
                    }
                    let remaining = ReaderLimits::MAX_TEXT_BYTES.saturating_sub(arg.len());
                    arg.push_str(clamp_utf8(part, remaining));
                }
            }
            Self::Result {
                plain: p_lines,
                raw: r_lines,
            } => {
                if p_lines.len() < ReaderLimits::MAX_RESULT_LINES
                    && let Some(cut) = cut_line_prefix(plain, PrefixKind::Padding { max_spaces: 5 })
                {
                    let plain_no_mark = plain.replace(CODE_MARK, "");
                    let (plain_part, raw_line) = if trim_right(&terminal_line.text) == plain_no_mark {
                        cut.split_plain_and_raw(plain, terminal_line, on_answer.is_some())
                    } else {
                        (cut.body, cut.body.replace(CODE_MARK, ""))
                    };
                    let (cleaned_plain, cleaned_raw) =
                        strip_program_key_hint_plain_and_raw(plain_part, &raw_line, Some(terminal_line));
                    p_lines.push(clamp_utf8(cleaned_plain, ReaderLimits::MAX_TEXT_BYTES).to_owned());
                    r_lines.push(clamp_utf8(&cleaned_raw, ReaderLimits::MAX_TEXT_BYTES).to_owned());
                }
            }
        }
    }

    #[must_use]
    pub fn finish(self) -> Option<RawBlockContent> {
        match self {
            Self::Prose {
                is_person, paragraphs, ..
            } => {
                if paragraphs.is_empty() {
                    return None;
                }
                if is_person {
                    Some(RawBlockContent::Person { paragraphs })
                } else {
                    Some(RawBlockContent::Agent {
                        paragraphs,
                        is_monospace: false,
                    })
                }
            }
            Self::PreMarker(mut lines) => {
                while lines.last().is_some_and(|p| p.text.is_empty()) {
                    lines.pop();
                }
                let mut iter = lines.into_iter();
                let mut paragraph = iter.next()?;
                for line in iter {
                    paragraph.append(line, "\n");
                }
                Some(RawBlockContent::Agent {
                    paragraphs: vec![paragraph],
                    is_monospace: true,
                })
            }
            Self::Tool { name, arg, .. } => {
                let bounded_name = clamp_utf8(&name, ReaderLimits::MAX_TEXT_BYTES).to_owned();
                let cleaned = strip_program_key_hint_suffix(&arg, None);
                let clean = clamp_utf8(trim_spaces(cleaned), ReaderLimits::MAX_TEXT_BYTES).to_owned();
                let preview = truncate_argument(&clean);
                Some(RawBlockContent::Tool {
                    name: bounded_name,
                    argument: clean,
                    preview,
                })
            }
            Self::Result { mut plain, mut raw } => {
                while plain.last().is_some_and(String::is_empty) {
                    plain.pop();
                    raw.pop();
                }
                if plain.is_empty() {
                    None
                } else {
                    Some(RawBlockContent::Result {
                        plain_lines: plain,
                        raw_lines: raw,
                    })
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fenced_prose_preserves_line_breaks_instead_of_joining_with_spaces() {
        let mut block = ActiveBlock::Prose {
            is_person: false,
            paragraphs: vec![RawParagraph::new("```rust", None, false, None)],
            new_para: false,
            last_table: false,
            table_rows: 0,
            last_len: 7,
            in_fence: Some(('`', 3)),
        };
        block.append_prose("pub fn offset_minutes() -> i32 { 60 }", None, false, false, None, None);
        block.append_prose("```", None, false, false, None, None);
        let ActiveBlock::Prose { paragraphs, .. } = block else {
            panic!("expected prose block");
        };
        assert_eq!(paragraphs.len(), 1);
        assert_eq!(
            paragraphs[0].text,
            "```rust\npub fn offset_minutes() -> i32 { 60 }\n```"
        );
    }
}
