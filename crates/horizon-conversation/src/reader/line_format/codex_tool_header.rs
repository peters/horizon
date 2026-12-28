//! The styled header row of a Codex tool call.

use crate::reader::common::{parse_tool_call, trim_spaces};
use crate::reader::input::{CellAttributes, TerminalColor, TerminalLine, is_zero_width};

/// Read `Called …` or `Calling …`, the header of a call to an MCP tool, and
/// return the name, the argument and whether the argument is complete. Codex
/// draws the verb in bold. A row with styles and a plain verb is a reply.
pub(super) fn codex_called_tool(rest: &str, line: &TerminalLine) -> Option<(String, String, bool)> {
    let (verb, tail) = rest
        .split_once(' ')
        .filter(|(verb, _)| matches!(*verb, "Called" | "Calling"))?;
    if line.has_ansi() && !starts_bold(line, verb) {
        return None;
    }
    let tail = trim_spaces(tail);
    Some(parse_tool_call(tail).unwrap_or_else(|| (verb.to_owned(), tail.to_owned(), true)))
}

/// Return `true` when the first `text` in `line` starts in bold.
fn starts_bold(line: &TerminalLine, text: &str) -> bool {
    line.text.find(text).is_some_and(|at| {
        let run = line.runs.iter().find(|run| (run.start..run.end).contains(&at));
        run.is_some_and(|run| run.attributes.contains(CellAttributes::BOLD))
    })
}

/// Return `true` when a hookless Codex bullet line matches the recorded styled
/// tool-header form (for example `• Running echo "low tide" > scratch.txt` in
/// `codex-perm-command-open.txt` and `• Ran ...` in `codex-tool-rows.txt`):
///
/// 1. The bullet glyph (`•` / `●`) is a non-dim, explicitly colored status dot
///    (green, red, or bright active foreground), never the dim default-fg prose
///    bullet (`\x1b[2m• \x1b[0m`).
/// 2. The tool verb token is bold with default foreground (and not dim/italic),
///    never colored markdown bold.
/// 3. The trailing argument is non-empty, non-bold, and syntax-highlighted with
///    at least one explicit foreground color.
///
/// Ordinary prose starting with a bold verb (such as `• **Updated** the config...`)
/// fails these checks and stays agent prose.
pub(super) fn is_codex_styled_tool_header(line: &TerminalLine, verb: &str, arg: &str) -> bool {
    header_style(line, verb, arg).is_some_and(|style| style.argument_has_color)
}

/// Return `true` when the header of a command has the style of the program.
/// Codex draws a command without syntax colors when it is large, for example
/// with one word of more than 256 bytes. The bold bullet then proves the
/// header, because the bullet of a reply is always dim.
pub(super) fn is_codex_command_header(line: &TerminalLine, verb: &str, arg: &str) -> bool {
    header_style(line, verb, arg).is_some_and(|style| style.argument_has_color || style.bullet_is_bold)
}

struct HeaderStyle {
    bullet_is_bold: bool,
    argument_has_color: bool,
}

/// Read the style of a header that has the bullet and the verb of the program
/// and an argument that is not bold.
fn header_style(line: &TerminalLine, verb: &str, arg: &str) -> Option<HeaderStyle> {
    if !line.has_ansi() || verb.is_empty() || arg.is_empty() {
        return None;
    }
    let bullet_len = if line.text.starts_with("• ") {
        '•'.len_utf8()
    } else if line.text.starts_with("● ") {
        '●'.len_utf8()
    } else {
        return None;
    };
    let rest_offset = bullet_len + 1;
    let rest = &line.text[rest_offset..];
    let trimmed_rest = rest.trim_start_matches(' ');
    let verb_start = rest_offset + (rest.len() - trimmed_rest.len());
    let verb_end = verb_start + verb.len();
    if line.text.get(verb_start..verb_end) != Some(verb) {
        return None;
    }

    let mut bullet_colored_non_dim = false;
    let mut bullet_is_bold = true;
    let mut verb_covered_default_bold = false;
    let mut argument_has_color = false;
    for run in &line.runs {
        if run.end > 0 && run.start < bullet_len {
            if run.attributes.contains(CellAttributes::DIM) || run.fg == TerminalColor::DefaultForeground {
                return None;
            }
            bullet_colored_non_dim = true;
            bullet_is_bold &= run.attributes.contains(CellAttributes::BOLD);
        }
        if run.end > verb_start && run.start < verb_end {
            if !run.attributes.contains(CellAttributes::BOLD)
                || run.attributes.contains(CellAttributes::DIM)
                || run.attributes.contains(CellAttributes::ITALIC)
                || run.fg != TerminalColor::DefaultForeground
            {
                return None;
            }
            verb_covered_default_bold = true;
        }
        if run.end > verb_end {
            let slice_start = run.start.max(verb_end);
            if let Some(slice) = line.text.get(slice_start..run.end)
                && slice.chars().any(|ch| !ch.is_whitespace() && !is_zero_width(ch))
            {
                if run.attributes.contains(CellAttributes::BOLD) {
                    return None;
                }
                if run.fg != TerminalColor::DefaultForeground {
                    argument_has_color = true;
                }
            }
        }
    }
    (bullet_colored_non_dim && verb_covered_default_bold).then_some(HeaderStyle {
        bullet_is_bold,
        argument_has_color,
    })
}
