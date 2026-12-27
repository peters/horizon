//! Structural extraction of trailing user-interrupt markers from agent
//! terminal output.
//!
//! Every rule matches a recorded glyph, column position, trailing body
//! position, and (when ANSI runs are present) muted cell style outside any
//! fenced code block. Plain words in agent prose never match.

use crate::model::AgentKind;
use crate::reader::claude::activity_row::restore_expand_hints;
use crate::reader::claude::history::{
    all_visible_runs_match, is_muted_fg, is_proved_claude_person_prompt_line, run_at_byte,
};
use crate::reader::claude::{drop_input_box_end, is_tool_call_row, parse_result_hook};
use crate::reader::common::{trim_right, trim_spaces, update_fence};
use crate::reader::input::{CellAttributes, ReaderLimits, TerminalColor, TerminalLine, TerminalLines};
use crate::reader::layout::collapsed_tool;
use crate::reader::wrap::compute_wrap_info;

const MAX_WRAPPED_CONTINUATIONS: usize = 3;
const MAX_CONTEXT_LOOKBACK: usize = 24;
const MAX_DECLINED_SUMMARY_LINES: usize = 24;
const MAX_AGENT_NAME_CHARS: usize = 32;

const INTERRUPTED_PREFIX: &str = "Interrupted · What should ";
const INTERRUPTED_SUFFIX: &str = " do instead?";
const DECLINED_QUESTION_HEADERS: [&str; 2] = [
    "● Declined to answer Claude's questions:",
    "⏺ Declined to answer Claude's questions:",
];

/// Structural kind of a trailing user-interrupt marker positively observed on
/// an agent terminal screen.
///
/// Exhaustive enum with no wildcard catch-all: absence of a recognised marker
/// is represented by `Option::None` and never clears a hooked `Working` turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InterruptMarkerKind {
    /// Claude Code stopped a submitted request before any reply or tool.
    PromptInterrupted,
    /// A result-hook interrupt row (`  ⎿  Interrupted · What should <agent> do instead?`)
    /// at the tail of the conversation body under a tool call, outside any
    /// fenced code block.
    ToolInterrupted,
    /// A column-0 muted system notice
    /// (`∷ Interrupted · What should <agent> do instead?`) at the tail of the
    /// conversation body after a streamed reply was stopped with `Esc`, outside
    /// any fenced code block.
    StreamInterrupted,
    /// A column-0 muted declined-question header
    /// (`● Declined to answer Claude's questions:`) followed by its `  ⎿ `
    /// result hook at the tail of the conversation body, outside any fenced
    /// code block.
    QuestionDeclined,
}

/// A positively observed trailing interrupt marker together with its monotonic
/// absolute logical line number (`TerminalLines::base_line + idx`) so the
/// attention board can prove the marker appeared for the current turn after
/// the last ledger hook.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct InterruptMarker {
    pub kind: InterruptMarkerKind,
    pub line_id: u64,
}

/// Extract a trailing user-interrupt marker from `input` for `kind`, if one is
/// structurally proved at the very end of the conversation body.
#[must_use]
pub fn extract_interrupt_marker(kind: AgentKind, input: &TerminalLines) -> Option<InterruptMarker> {
    if !matches!(kind, AgentKind::Claude | AgentKind::Agy) || input.lines.is_empty() {
        return None;
    }
    let slice_start = input.lines.len().saturating_sub(ReaderLimits::MAX_PARSED_LINES);
    let window_base = input.base_line.saturating_add(slice_start as u64);
    let terminal_slice = &input.lines[slice_start..];
    let plain_slice: Vec<String> = terminal_slice.iter().map(|line| trim_right(&line.text)).collect();
    let body_end = drop_input_box_end(&plain_slice, terminal_slice);
    if body_end == 0 {
        return None;
    }

    let wrap = compute_wrap_info(&plain_slice, terminal_slice, body_end, None, false);
    let last_idx = (0..body_end).rev().find(|&idx| !plain_slice[idx].is_empty())?;
    let prompt_stop = kind == AgentKind::Claude && is_prompt_interrupt(terminal_slice, last_idx);
    let in_fence = fence_flags(&plain_slice[..body_end], &wrap, prompt_stop);
    if in_fence[last_idx] {
        return None;
    }
    if prompt_stop {
        return Some(InterruptMarker {
            kind: InterruptMarkerKind::PromptInterrupted,
            line_id: window_base.saturating_add(last_idx as u64),
        });
    }

    match_tool_interrupted(&plain_slice, terminal_slice, &in_fence, last_idx, window_base)
        .or_else(|| match_stream_interrupted(&plain_slice, terminal_slice, &in_fence, last_idx, window_base))
        .or_else(|| match_question_declined(&plain_slice, terminal_slice, &in_fence, last_idx, window_base))
}

fn fence_flags(lines: &[String], wrap: &crate::reader::wrap::WrapInfo, check_prompt: bool) -> Vec<bool> {
    let mut flags = vec![false; lines.len()];
    let mut active_fence = None;
    for (idx, line) in lines.iter().enumerate() {
        // A prompt example can be inside a fence opened on a speaker row.
        let text = if check_prompt && active_fence.is_none() {
            line.strip_prefix("● ")
                .or_else(|| line.strip_prefix("⏺ "))
                .or_else(|| line.strip_prefix("❯ "))
                .unwrap_or(line)
        } else {
            line
        };
        let trimmed = trim_spaces(text);
        let before = active_fence;
        if !wrap.is_wrapped(idx) {
            update_fence(&mut active_fence, trimmed);
        }
        flags[idx] = before.is_some() || active_fence.is_some();
    }
    flags
}

/// Both the history reader and the trailing stop check use the same proof.
/// The caller excludes code fences. A hook on its own is still a result.
pub(super) fn is_prompt_interrupt(rows: &[TerminalLine], idx: usize) -> bool {
    const HOOK: &str = "  ⎿ \u{a0}Interrupted · What should Claude do instead?";
    let hook = &rows[idx];
    if hook.text.trim_end() != HOOK
        || hook.has_links()
        || !hook.has_ansi()
        || hook.runs.last().is_none_or(|run| run.end < HOOK.len())
        || !all_visible_runs_match(hook, 2, HOOK.len(), |run| {
            run.attributes == CellAttributes::NONE
                && is_muted_fg(run.fg, run.attributes)
                && run.bg == TerminalColor::DefaultBackground
        })
    {
        return false;
    }

    let context = &rows[idx.saturating_sub(MAX_CONTEXT_LOOKBACK)..idx];
    let Some(start) = context.iter().rposition(|line| !line.text.starts_with("  ")) else {
        return false;
    };
    let prompt = &context[start];
    let Some(request) = prompt.text.strip_prefix("❯ ") else {
        return false;
    };
    let Some(marker) = run_at_byte(prompt, 0) else {
        return false;
    };
    !request.trim_start().starts_with(['/', '!'])
        && complete_prompt_row(prompt)
        && is_muted_fg(marker.fg, marker.attributes)
        && is_proved_claude_person_prompt_line(&prompt.text, prompt)
        && context[start + 1..].iter().all(|line| {
            complete_prompt_row(line)
                && parse_result_hook(&line.text).is_none()
                && all_visible_runs_match(line, 0, line.text.len(), |run| run.bg == marker.bg)
        })
}

fn complete_prompt_row(line: &TerminalLine) -> bool {
    // At the style run limit, the line can contain text beyond the last proved cell.
    !line.has_links() && line.runs.last().is_some_and(|run| run.end == line.text.len())
}

fn match_tool_interrupted(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    in_fence: &[bool],
    last_idx: usize,
    window_base: u64,
) -> Option<InterruptMarker> {
    let min_start = last_idx.saturating_sub(MAX_WRAPPED_CONTINUATIONS);
    for hook_idx in (min_start..=last_idx).rev() {
        if in_fence[hook_idx] {
            continue;
        }
        let Some(cut) = parse_result_hook(&plain_slice[hook_idx]) else {
            if !is_wrapped_continuation(&plain_slice[hook_idx], &terminal_slice[hook_idx]) {
                break;
            }
            continue;
        };
        if !line_is_muted_from(
            &plain_slice[hook_idx],
            &terminal_slice[hook_idx],
            leading_spaces(&plain_slice[hook_idx]),
        ) {
            return None;
        }
        let joined = join_marker_text(cut.body, &plain_slice[(hook_idx + 1)..=last_idx]);
        if !is_interrupted_prompt_text(&joined) {
            return None;
        }
        if !has_preceding_tool_context(plain_slice, terminal_slice, hook_idx) {
            return None;
        }
        return Some(InterruptMarker {
            kind: InterruptMarkerKind::ToolInterrupted,
            line_id: window_base.saturating_add(hook_idx as u64),
        });
    }
    None
}

fn match_stream_interrupted(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    in_fence: &[bool],
    last_idx: usize,
    window_base: u64,
) -> Option<InterruptMarker> {
    let min_start = last_idx.saturating_sub(MAX_WRAPPED_CONTINUATIONS);
    for notice_idx in (min_start..=last_idx).rev() {
        if in_fence[notice_idx] {
            continue;
        }
        let plain = &plain_slice[notice_idx];
        let Some(rest) = plain.strip_prefix("∷ ").or_else(|| plain.strip_prefix("∷\u{00A0}")) else {
            if !is_wrapped_continuation(plain, &terminal_slice[notice_idx]) {
                break;
            }
            continue;
        };
        if !line_is_muted_from(plain, &terminal_slice[notice_idx], 0) {
            return None;
        }
        let joined = join_marker_text(rest, &plain_slice[(notice_idx + 1)..=last_idx]);
        if !is_interrupted_prompt_text(&joined) {
            return None;
        }
        return Some(InterruptMarker {
            kind: InterruptMarkerKind::StreamInterrupted,
            line_id: window_base.saturating_add(notice_idx as u64),
        });
    }
    None
}

fn match_question_declined(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    in_fence: &[bool],
    last_idx: usize,
    window_base: u64,
) -> Option<InterruptMarker> {
    let min_start = last_idx.saturating_sub(MAX_DECLINED_SUMMARY_LINES);
    for header_idx in (min_start..=last_idx).rev() {
        if in_fence[header_idx] {
            continue;
        }
        let plain = &plain_slice[header_idx];
        if DECLINED_QUESTION_HEADERS.contains(&plain.as_str()) {
            let has_hook_below = header_idx < last_idx && parse_result_hook(&plain_slice[header_idx + 1]).is_some();
            if !has_hook_below {
                return None;
            }
            let glyph_muted = !terminal_slice[header_idx].has_ansi()
                || run_at_byte(&terminal_slice[header_idx], 0).is_some_and(|run| is_muted_fg(run.fg, run.attributes));
            if !glyph_muted {
                return None;
            }
            return Some(InterruptMarker {
                kind: InterruptMarkerKind::QuestionDeclined,
                line_id: window_base.saturating_add(header_idx as u64),
            });
        }
        // Only walk backward across the declined question's own result hook and
        // indented summary lines.
        if !plain.is_empty() && leading_spaces(plain) < 2 && parse_result_hook(plain).is_none() {
            break;
        }
    }
    None
}

fn has_preceding_tool_context(plain_slice: &[String], terminal_slice: &[TerminalLine], hook_idx: usize) -> bool {
    let min_scan = hook_idx.saturating_sub(MAX_CONTEXT_LOOKBACK);
    let terminal_slice = &terminal_slice[min_scan..];
    let mut plain_slice = plain_slice[min_scan..].to_vec();
    restore_expand_hints(&mut plain_slice, terminal_slice);
    for idx in (0..hook_idx - min_scan).rev() {
        let plain = &plain_slice[idx];
        if plain.is_empty() {
            continue;
        }
        if plain.starts_with("❯ ") || plain.starts_with("❯\u{00A0}") || plain.starts_with("> ") {
            return false;
        }
        if parse_result_hook(plain).is_some() || collapsed_tool(plain).is_some() {
            return true;
        }
        if let Some(rest) = plain.strip_prefix("● ").or_else(|| plain.strip_prefix("⏺ ")) {
            return is_tool_call_row(&plain_slice[idx..], &terminal_slice[idx]) || rest.starts_with("Ran (");
        }
    }
    false
}

fn is_wrapped_continuation(plain: &str, terminal_line: &TerminalLine) -> bool {
    let indent = leading_spaces(plain);
    if indent < 2 {
        return false;
    }
    let trimmed = &plain[indent..];
    if trimmed.is_empty()
        || trimmed.starts_with('●')
        || trimmed.starts_with('⏺')
        || trimmed.starts_with('❯')
        || trimmed.starts_with('∷')
        || trimmed.starts_with('⎿')
    {
        return false;
    }
    line_is_muted_from(plain, terminal_line, indent)
}

fn line_is_muted_from(plain: &str, terminal_line: &TerminalLine, start: usize) -> bool {
    if !terminal_line.has_ansi() {
        return true;
    }
    all_visible_runs_match(terminal_line, start, plain.len(), |run| {
        is_muted_fg(run.fg, run.attributes)
    })
}

fn join_marker_text(first: &str, continuations: &[String]) -> String {
    let mut out = String::with_capacity(first.len() + continuations.iter().map(String::len).sum::<usize>() + 4);
    push_normalized_words(&mut out, first);
    for line in continuations {
        push_normalized_words(&mut out, line);
    }
    out
}

fn push_normalized_words(out: &mut String, part: &str) {
    for word in part.split(|ch: char| ch.is_whitespace() || ch == '\u{00A0}') {
        if word.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
}

fn is_interrupted_prompt_text(text: &str) -> bool {
    let Some(rest) = text.strip_prefix(INTERRUPTED_PREFIX) else {
        return false;
    };
    let Some(agent_name) = rest.strip_suffix(INTERRUPTED_SUFFIX) else {
        return false;
    };
    let trimmed = agent_name.trim();
    !trimmed.is_empty()
        && trimmed.chars().count() <= MAX_AGENT_NAME_CHARS
        && trimmed.chars().all(|ch| ch.is_ascii_alphabetic() || ch == ' ')
}

fn leading_spaces(line: &str) -> usize {
    line.bytes().take_while(|&b| b == b' ').count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::input::TerminalLines;

    fn lines_from(base_line: u64, text: &str) -> TerminalLines {
        TerminalLines::from_raw_lines(base_line, text.lines())
    }

    #[test]
    fn a_stop_above_a_clear_does_not_stop_the_new_session() {
        let field = "\n────────────────────\n❯\u{00A0}\n────────────────────\n";
        let stop = concat!(
            "\x1b[38;2;255;107;128m●\x1b[39m \x1b[1mBash\x1b[0m(sleep 15)\n",
            "\x1b[38;2;153;153;153m  ⎿ \u{00A0}Interrupted · What should Claude do instead?\x1b[39m\n",
        );
        assert!(extract_interrupt_marker(AgentKind::Claude, &lines_from(0, &format!("{stop}{field}"))).is_some());
        for logo in ["", " ▐▛███▛█   Claude Code v2.1.358\n"] {
            let mut rows = lines_from(0, &format!("{stop}{field}Conversation cleared\n{logo}{field}"));
            let mark = rows.lines.iter_mut().find(|row| row.text == "Conversation cleared");
            mark.expect("mark").mark_clear();
            assert_eq!(extract_interrupt_marker(AgentKind::Claude, &rows), None, "{logo:?}");
        }
    }

    #[test]
    fn extracts_tool_interrupted_from_real_claude_and_agy_structures() {
        let claude = lines_from(
            10,
            concat!(
                "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mRun bash command: sleep 15\x1b[39m\n",
                "\n",
                "\x1b[38;2;255;107;128m\x1b[49m●\x1b[39m \x1b[1mBash\x1b[0m(sleep 15)\n",
                "\x1b[38;2;153;153;153m  ⎿ \u{00A0}Interrupted · What should Claude do instead?\x1b[39m\n",
                "\n",
                "────────────────────────────────────────\n",
                "❯\u{00A0}\n",
                "────────────────────────────────────────\n",
            ),
        );
        assert_eq!(
            extract_interrupt_marker(AgentKind::Claude, &claude),
            Some(InterruptMarker {
                kind: InterruptMarkerKind::ToolInterrupted,
                line_id: 13,
            })
        );

        let agy = lines_from(
            5,
            concat!(
                "> Run the shell command: sleep 30; echo done\n",
                "● Ran (sleep 30; echo done) (ctrl+o to expand)\n",
                " ┃ Auto is now the default agent mode\n",
                "  ⎿  Interrupted · What should Antigravity CLI do instead?\n",
                "────────────────────────────────────────\n",
                ">\n",
                "────────────────────────────────────────\n",
            ),
        );
        assert_eq!(
            extract_interrupt_marker(AgentKind::Agy, &agy),
            Some(InterruptMarker {
                kind: InterruptMarkerKind::ToolInterrupted,
                line_id: 8,
            })
        );
    }

    #[test]
    fn extracts_stream_interrupted_including_narrow_wrapped_notice() {
        let narrow = lines_from(
            20,
            concat!(
                "\x1b[38;2;255;255;255m●\x1b[39m Tide pools shelter mussels and\n",
                "  barnacles along the shore\n",
                "\n",
                "\x1b[38;2;153;153;153m∷\x1b[39m \x1b[3m\x1b[38;2;153;153;153mInterrupted · What should\x1b[0m\n",
                "  \x1b[3m\x1b[38;2;153;153;153mClaude do instead?\x1b[0m\n",
                "\n",
                "──────────────────────────────\n",
                "❯\u{00A0}\n",
                "──────────────────────────────\n",
            ),
        );
        assert_eq!(
            extract_interrupt_marker(AgentKind::Claude, &narrow),
            Some(InterruptMarker {
                kind: InterruptMarkerKind::StreamInterrupted,
                line_id: 23,
            })
        );
    }

    #[test]
    fn extracts_question_declined_from_real_claude_structure() {
        let declined = lines_from(
            40,
            concat!(
                "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mAsk me two questions.\x1b[39m\n",
                "\n",
                "\x1b[38;2;153;153;153m\x1b[49m●\x1b[39m Declined to answer Claude's questions:\n",
                "\x1b[38;2;153;153;153m  ⎿ \u{00A0}· Which tide zone? (High / Low)\x1b[39m\n",
                "     \x1b[38;2;153;153;153m· Which tool? (Net / Bucket)\x1b[39m\n",
                "\n",
                "────────────────────────────────────────\n",
                "❯\u{00A0}\n",
                "────────────────────────────────────────\n",
            ),
        );
        assert_eq!(
            extract_interrupt_marker(AgentKind::Claude, &declined),
            Some(InterruptMarker {
                kind: InterruptMarkerKind::QuestionDeclined,
                line_id: 42,
            })
        );
    }

    #[test]
    fn rejects_interrupted_words_in_prose_fences_or_older_turns() {
        // Agent prose mentioning "Interrupted · What should Claude do instead?"
        let prose = lines_from(
            0,
            concat!(
                "\x1b[38;2;255;255;255m●\x1b[39m When you press Esc, Claude prints:\n",
                "  Interrupted · What should Claude do instead?\n",
                "────────────────────────────────────────\n",
                "❯\u{00A0}\n",
                "────────────────────────────────────────\n",
            ),
        );
        assert_eq!(extract_interrupt_marker(AgentKind::Claude, &prose), None);

        // Agent prose inside an open fenced code block.
        let fenced = lines_from(
            0,
            concat!(
                "● Example:\n",
                "  ```\n",
                "  ∷ Interrupted · What should Claude do instead?\n",
                "────────────────────────────────────────\n",
                "❯\u{00A0}\n",
                "────────────────────────────────────────\n",
            ),
        );
        assert_eq!(extract_interrupt_marker(AgentKind::Claude, &fenced), None);

        // Unmuted white `● Declined to answer Claude's questions:` prose.
        let white_declined = lines_from(
            0,
            concat!(
                "\x1b[38;2;255;255;255m●\x1b[39m Declined to answer Claude's questions:\n",
                "\x1b[38;2;255;255;255m  ⎿  just prose\x1b[39m\n",
                "────────────────────────────────────────\n",
                "❯\u{00A0}\n",
                "────────────────────────────────────────\n",
            ),
        );
        assert_eq!(extract_interrupt_marker(AgentKind::Claude, &white_declined), None);

        // Interrupt marker from an earlier turn, followed by a new streaming turn.
        let older_turn = lines_from(
            0,
            concat!(
                "\x1b[38;2;255;107;128m●\x1b[39m \x1b[1mBash\x1b[0m(sleep 15)\n",
                "\x1b[38;2;153;153;153m  ⎿ \u{00A0}Interrupted · What should Claude do instead?\x1b[39m\n",
                "\n",
                "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mWrite an essay.\x1b[39m\n",
                "\n",
                "\x1b[38;2;255;255;255m●\x1b[39m 1. Tide pools form in rocky hollows.\n",
                "────────────────────────────────────────\n",
                "❯\u{00A0}\n",
                "────────────────────────────────────────\n",
            ),
        );
        assert_eq!(extract_interrupt_marker(AgentKind::Claude, &older_turn), None);
    }

    #[test]
    fn extracts_interrupt_marker_when_input_field_holds_restored_text() {
        use crate::reader::{AgentInputField, extract_agent_input_field};

        let border = "\x1b[38;2;136;136;136m────────────────────────────────────────";
        let footer = "\x1b[39m  \x1b[38;2;72;150;140m⏸ plan mode on\x1b[38;2;153;153;153m (shift+tab to cycle)\x1b[39m";

        let tool_with_restored = TerminalLines::from_raw_lines(
            10,
            [
                "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mRun bash command: sleep 15\x1b[39m",
                "",
                "\x1b[38;2;255;107;128m\x1b[49m●\x1b[39m \x1b[1mBash\x1b[0m(sleep 15)",
                "\x1b[38;2;153;153;153m  ⎿ \u{00A0}Interrupted · What should Claude do instead?\x1b[39m",
                "",
                border,
                "\x1b[39m❯\u{00A0}Write a 50-line essay about coastal kelp forests.",
                border,
                footer,
            ],
        );
        assert_eq!(
            extract_agent_input_field(AgentKind::Claude, &tool_with_restored),
            AgentInputField::NonEmpty {
                text: "Write a 50-line essay about coastal kelp forests.".to_owned(),
                line_count: 1,
            }
        );
        assert_eq!(
            extract_interrupt_marker(AgentKind::Claude, &tool_with_restored),
            Some(InterruptMarker {
                kind: InterruptMarkerKind::ToolInterrupted,
                line_id: 13,
            })
        );

        let stream_with_multiline_restored = TerminalLines::from_raw_lines(
            30,
            [
                "\x1b[38;2;255;255;255m●\x1b[39m Tide pools shelter mussels along the shore",
                "",
                "\x1b[38;2;153;153;153m∷\x1b[39m \x1b[3m\x1b[38;2;153;153;153mInterrupted · What should Claude do instead?\x1b[0m",
                "",
                border,
                "\x1b[39m❯\u{00A0}First restored line",
                "  Second restored line",
                border,
                footer,
            ],
        );
        assert_eq!(
            extract_agent_input_field(AgentKind::Claude, &stream_with_multiline_restored),
            AgentInputField::NonEmpty {
                text: "First restored line\nSecond restored line".to_owned(),
                line_count: 2,
            }
        );
        assert_eq!(
            extract_interrupt_marker(AgentKind::Claude, &stream_with_multiline_restored),
            Some(InterruptMarker {
                kind: InterruptMarkerKind::StreamInterrupted,
                line_id: 32,
            })
        );
    }
}
