//! Observation of the agent's own terminal input field at the bottom of the
//! screen.
//!
//! Used by both the desktop conversation composer and the away-device sync
//! input path so neither surface sends into a non-empty terminal input field
//! with foreign text, and so restored prompts after Stop can be moved back to
//! the composer and cleared with screen-confirmed emptiness.

use crate::model::{AgentKind, PermissionPromptKind};
use crate::reader::agent_common::{drop_agent_tail, is_agent_empty_prompt, is_agent_footer_hint, is_dim_placeholder};
use crate::reader::claude::{extract_trailing_question_present, input_box_span};
use crate::reader::common::{is_border, strip_left, trim_right, trim_spaces};
use crate::reader::input::{ReaderLimits, TerminalLine, TerminalLines, clamp_utf8};
use crate::reader::permission::extract_trailing_permission;

/// Observed state of the agent's own terminal input field.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum AgentInputField {
    /// No active input field was observed (for example, a permission prompt,
    /// question card, overlay, or alternate screen is open, or no input box
    /// is visible).
    #[default]
    Unavailable,
    /// The agent's input field is visible and empty (or shows only a dim
    /// placeholder).
    Empty,
    /// The agent's input field is visible and contains non-empty text.
    NonEmpty {
        /// Extracted visible text across the lines of the input field, joined
        /// with `\n` and bounded by [`ReaderLimits::MAX_TEXT_BYTES`].
        text: String,
        /// Number of visual rows occupied by the non-empty content (>= 1).
        line_count: usize,
    },
}

impl AgentInputField {
    /// Whether the observed input field holds non-empty text.
    #[must_use]
    pub const fn is_non_empty(&self) -> bool {
        matches!(self, Self::NonEmpty { .. })
    }

    /// Borrow the observed non-empty text, if any.
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::NonEmpty { text, .. } => Some(text.as_str()),
            Self::Unavailable | Self::Empty => None,
        }
    }

    /// Visual row count of the observed non-empty content, or `0` when empty
    /// or unavailable.
    #[must_use]
    pub const fn line_count(&self) -> usize {
        match self {
            Self::NonEmpty { line_count, .. } => *line_count,
            Self::Unavailable | Self::Empty => 0,
        }
    }
}

/// Observe the agent's own terminal input field at the tail of `input`.
#[must_use]
pub fn extract_agent_input_field(kind: AgentKind, input: &TerminalLines) -> AgentInputField {
    if input.lines.is_empty() {
        return AgentInputField::Unavailable;
    }
    let slice_start = input.lines.len().saturating_sub(ReaderLimits::MAX_PARSED_LINES);
    let terminal_slice: &[TerminalLine] = &input.lines[slice_start..];
    let plain_slice: Vec<String> = terminal_slice.iter().map(|line| trim_right(&line.text)).collect();

    match kind {
        AgentKind::Claude => extract_claude_input_field(terminal_slice, &plain_slice),
        AgentKind::Codex => extract_codex_input_field(terminal_slice, &plain_slice),
        AgentKind::Agy | AgentKind::Grok => extract_line_agent_input_field(kind, terminal_slice, &plain_slice),
        AgentKind::OpenCode | AgentKind::KiloCode | AgentKind::Pi => AgentInputField::Unavailable,
    }
}

fn extract_claude_input_field(terminal_slice: &[TerminalLine], plain_slice: &[String]) -> AgentInputField {
    if extract_trailing_question_present(terminal_slice, plain_slice) {
        return AgentInputField::Unavailable;
    }
    if let Some((_, prompt)) = extract_trailing_permission(AgentKind::Claude, terminal_slice, plain_slice)
        && prompt.kind != PermissionPromptKind::Unknown
    {
        return AgentInputField::Unavailable;
    }
    let Some((upper, lower)) = input_box_span(plain_slice, terminal_slice) else {
        return AgentInputField::Unavailable;
    };
    let first_idx = upper + 1;
    let draft = &plain_slice[first_idx..lower];
    let Some(first_plain) = draft.first() else {
        return AgentInputField::Unavailable;
    };
    let first_body = strip_prompt_lead(first_plain, '❯');
    if draft.len() == 1 && (trim_spaces(first_body).is_empty() || is_dim_placeholder(&terminal_slice[first_idx])) {
        return AgentInputField::Empty;
    }
    collect_field_lines(first_body, &draft[1..], 2)
}

fn extract_codex_input_field(terminal_slice: &[TerminalLine], plain_slice: &[String]) -> AgentInputField {
    if let Some((_, prompt)) = extract_trailing_permission(AgentKind::Codex, terminal_slice, plain_slice)
        && prompt.kind != PermissionPromptKind::Unknown
    {
        return AgentInputField::Unavailable;
    }
    let body_end = drop_agent_tail(terminal_slice, plain_slice, AgentKind::Codex);
    let tail_plain = &plain_slice[body_end..];
    let tail_term = &terminal_slice[body_end..];
    let Some(prompt_rel) = tail_plain.iter().position(|line| {
        let trimmed = trim_spaces(line);
        is_agent_empty_prompt(line) || trimmed.starts_with("› ") || trimmed.starts_with("›\u{00A0}")
    }) else {
        return AgentInputField::Unavailable;
    };
    let first_plain = &tail_plain[prompt_rel];
    if is_agent_empty_prompt(first_plain) || is_dim_placeholder(&tail_term[prompt_rel]) {
        return AgentInputField::Empty;
    }
    let first_body = strip_prompt_lead(trim_spaces(first_plain), '›');
    let mut cont_end = prompt_rel + 1;
    while cont_end < tail_plain.len() {
        let line = &tail_plain[cont_end];
        if line.is_empty() || !line.starts_with("  ") || is_agent_footer_hint(line, AgentKind::Codex) {
            break;
        }
        cont_end += 1;
    }
    collect_field_lines(first_body, &tail_plain[(prompt_rel + 1)..cont_end], 2)
}

fn extract_line_agent_input_field(
    kind: AgentKind,
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
) -> AgentInputField {
    if let Some((_, prompt)) = extract_trailing_permission(kind, terminal_slice, plain_slice)
        && prompt.kind != PermissionPromptKind::Unknown
    {
        return AgentInputField::Unavailable;
    }
    let body_end = drop_agent_tail(terminal_slice, plain_slice, kind);
    let tail_plain = &plain_slice[body_end..];
    let tail_term = &terminal_slice[body_end..];
    let glyphs: &[char] = match kind {
        AgentKind::Agy => &['>'],
        AgentKind::Grok => &['❯', '>'],
        _ => return AgentInputField::Unavailable,
    };
    let Some((prompt_rel, glyph)) = tail_plain.iter().enumerate().find_map(|(i, line)| {
        let lead = strip_left(line, 2);
        if is_agent_empty_prompt(lead) {
            let g = trim_spaces(lead).chars().next()?;
            return glyphs.contains(&g).then_some((i, g));
        }
        for &g in glyphs {
            if let Some(rest) = lead.strip_prefix(g)
                && (rest.starts_with(' ') || rest.starts_with('\u{00A0}'))
            {
                return Some((i, g));
            }
        }
        None
    }) else {
        return AgentInputField::Unavailable;
    };
    let first_plain = strip_left(&tail_plain[prompt_rel], 2);
    if is_agent_empty_prompt(first_plain) || is_dim_placeholder(&tail_term[prompt_rel]) {
        return AgentInputField::Empty;
    }
    let first_body = strip_prompt_lead(first_plain, glyph);
    let mut cont_end = prompt_rel + 1;
    while cont_end < tail_plain.len() {
        let line = &tail_plain[cont_end];
        if line.is_empty() || is_border(line) || !line.starts_with("  ") || is_agent_footer_hint(line, kind) {
            break;
        }
        cont_end += 1;
    }
    collect_field_lines(first_body, &tail_plain[(prompt_rel + 1)..cont_end], 2)
}

fn strip_prompt_lead(line: &str, glyph: char) -> &str {
    let rest = line.strip_prefix(glyph).unwrap_or(line);
    rest.strip_prefix(' ')
        .or_else(|| rest.strip_prefix('\u{00A0}'))
        .unwrap_or(rest)
}

fn collect_field_lines(first_body: &str, continuations: &[String], gutter_spaces: usize) -> AgentInputField {
    let mut lines: Vec<&str> = Vec::with_capacity(1 + continuations.len());
    lines.push(first_body.trim_end());
    for line in continuations {
        lines.push(strip_left(line, gutter_spaces).trim_end());
    }
    while lines.last().is_some_and(|l| trim_spaces(l).is_empty()) {
        lines.pop();
    }
    if lines.is_empty() || lines.iter().all(|l| trim_spaces(l).is_empty()) {
        return AgentInputField::Empty;
    }
    let line_count = lines.len();
    let joined = lines.join("\n");
    let text = clamp_utf8(&joined, ReaderLimits::MAX_TEXT_BYTES).to_owned();
    AgentInputField::NonEmpty { text, line_count }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::{AgentInputField, extract_agent_input_field};
    use crate::reader::TerminalLines;
    use crate::{AgentKind, BlockBody, Node, document};

    fn load_fixture(file: &str) -> TerminalLines {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("terminal")
            .join(file);
        let raw =
            fs::read_to_string(&path).unwrap_or_else(|err| panic!("failed to read fixture {}: {err}", path.display()));
        let decoded = raw.replace("\\x1b", "\x1b");
        TerminalLines::from_raw_lines(0, decoded.lines())
    }

    fn plain_text_of_nodes(nodes: &[Node]) -> String {
        let mut out = String::new();
        for node in nodes {
            if let Node::Paragraph(inlines) = node {
                if !out.is_empty() {
                    out.push('\n');
                }
                for inline in inlines {
                    out.push_str(&inline.text);
                }
            }
        }
        out
    }

    #[test]
    fn real_claude_stop_recordings_classify_restored_and_empty_input_fields() {
        let case_a = load_fixture("claude-stop-a-before-reply.txt");
        assert_eq!(
            extract_agent_input_field(AgentKind::Claude, &case_a),
            AgentInputField::NonEmpty {
                text: "Write a 50-line essay about coastal kelp forests.".to_owned(),
                line_count: 1,
            }
        );

        let case_b = load_fixture("claude-stop-b-streaming.txt");
        assert_eq!(
            extract_agent_input_field(AgentKind::Claude, &case_b),
            AgentInputField::Empty
        );

        let case_c = load_fixture("claude-stop-c-tool.txt");
        assert_eq!(
            extract_agent_input_field(AgentKind::Claude, &case_c),
            AgentInputField::Empty
        );

        let case_d = load_fixture("claude-stop-d-queued.txt");
        assert_eq!(
            extract_agent_input_field(AgentKind::Claude, &case_d),
            AgentInputField::NonEmpty {
                text: "Write a 35-line rhyming poem about tide pools.".to_owned(),
                line_count: 1,
            }
        );
    }

    #[test]
    fn real_claude_multiline_wrapped_and_dim_placeholder_input_boxes() {
        let border =
            "\x1b[38;2;136;136;136m────────────────────────────────────────────────────────────────────────────────";
        let footer = "\x1b[39m  \x1b[38;2;72;150;140m⏸ plan mode on\x1b[38;2;153;153;153m (shift+tab to cycle)\x1b[39m";

        let multiline = TerminalLines::from_raw_lines(
            0,
            [
                "\x1b[39m● Previous reply",
                "",
                border,
                "\x1b[39m❯\u{00A0}First line of prompt",
                "  Second line of prompt",
                "  Third line of prompt",
                border,
                footer,
            ],
        );
        assert_eq!(
            extract_agent_input_field(AgentKind::Claude, &multiline),
            AgentInputField::NonEmpty {
                text: "First line of prompt\nSecond line of prompt\nThird line of prompt".to_owned(),
                line_count: 3,
            }
        );

        let dim_placeholder = TerminalLines::from_raw_lines(
            0,
            [
                "\x1b[39m● Previous reply",
                "",
                border,
                "\x1b[39m❯\u{00A0}\x1b[2mTry \"refactor notes.txt\"\x1b[0m",
                border,
                footer,
            ],
        );
        assert_eq!(
            extract_agent_input_field(AgentKind::Claude, &dim_placeholder),
            AgentInputField::Empty
        );
    }

    #[test]
    fn real_codex_stop_recordings_leave_input_empty_and_keep_interrupted_notice_outside_person_bubble() {
        let stop_a = load_fixture("codex-stop-a-before-reply.txt");
        assert_eq!(
            extract_agent_input_field(AgentKind::Codex, &stop_a),
            AgentInputField::Empty
        );

        let doc_a = document::build(AgentKind::Codex, &stop_a, None);
        assert!(doc_a.has_conversation_form);
        assert!(
            doc_a.status.is_none(),
            "Codex after Stop must stay idle, not active Working: {:?}",
            doc_a.status
        );
        let last_two = &doc_a.blocks[doc_a.blocks.len().saturating_sub(2)..];
        assert_eq!(last_two.len(), 2);
        match &last_two[0].body {
            BlockBody::Person(nodes) => {
                let text = plain_text_of_nodes(nodes);
                assert_eq!(text, "Write a detailed 50-line essay about intertidal barnacles.");
                assert!(
                    !text.contains("Conversation interrupted"),
                    "interrupted notice must not fold into the person bubble: {text:?}"
                );
            }
            other => panic!("expected trailing person bubble before interrupt notice, got {other:?}"),
        }
        match &last_two[1].body {
            BlockBody::Agent(nodes) => {
                let text = plain_text_of_nodes(nodes);
                assert_eq!(text, "Conversation interrupted - use /feedback if something went wrong");
            }
            other => panic!("expected agent notice block after Stop, got {other:?}"),
        }

        let stop_next = load_fixture("codex-stop-a-next.txt");
        assert_eq!(
            extract_agent_input_field(AgentKind::Codex, &stop_next),
            AgentInputField::Empty
        );
    }

    #[test]
    fn codex_typed_text_in_input_field_is_observed_and_square_in_code_or_person_band_stays_intact() {
        let typed = TerminalLines::from_raw_lines(
            0,
            [
                "\x1b[1;2m› \x1b[0m\x1b[48;2;53;56;64mHello",
                "\x1b[2m• \x1b[0mHi there.",
                "",
                "\x1b[1m›\x1b[0m draft typed in terminal",
                "  \x1b[38;2;246;226;183mGPT-6-Luna low\x1b[38;2;140;145;155m · /workspace/tide-pool\x1b[39m",
                "  ? for shortcuts",
            ],
        );
        assert_eq!(
            extract_agent_input_field(AgentKind::Codex, &typed),
            AgentInputField::NonEmpty {
                text: "draft typed in terminal".to_owned(),
                line_count: 1,
            }
        );

        let in_code_fence = TerminalLines::from_raw_lines(
            0,
            [
                "\x1b[1;2m› \x1b[0m\x1b[48;2;53;56;64mShow a square bullet in code",
                "\x1b[2m• \x1b[0m```",
                "■ Conversation interrupted - literal code line",
                "```",
                "\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m",
                "  ? for shortcuts",
            ],
        );
        let doc = document::build(AgentKind::Codex, &in_code_fence, None);
        let agent_blocks: Vec<_> = doc
            .blocks
            .iter()
            .filter(|b| matches!(b.body, BlockBody::Agent(_)))
            .collect();
        assert_eq!(
            agent_blocks.len(),
            1,
            "code fence line starting with ■ must not split agent block"
        );
    }

    #[test]
    fn claude_multi_question_screens_report_unavailable_input_field() {
        for fixture in [
            "claude-question-mq-open.txt",
            "claude-question-mq-down-tab1.txt",
            "claude-question-mq-tab2.txt",
            "claude-question-mq-after-left.txt",
            "claude-question-mq-review.txt",
            "claude-question-multi-open.txt",
            "claude-question-multi-next.txt",
            "claude-question-multi-review.txt",
        ] {
            let lines = load_fixture(fixture);
            assert_eq!(
                extract_agent_input_field(AgentKind::Claude, &lines),
                AgentInputField::Unavailable,
                "multi-question screen {fixture} must report Unavailable input field"
            );
        }
    }
}
