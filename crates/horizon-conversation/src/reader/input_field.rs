//! Observation of the agent's own terminal input field at the bottom of the
//! screen.
//!
//! Used by both the desktop conversation composer and the away-device sync
//! input path so neither surface sends into a non-empty terminal input field
//! with foreign text, and so restored prompts after Stop can be moved back to
//! the composer and cleared with screen-confirmed emptiness.

use crate::model::AgentKind;
use crate::reader::agent_common::codex::{locate_codex_composer_span, special_field_marker};
use crate::reader::agent_common::codex_status_rows::open_search;
use crate::reader::agent_common::tail::pi_composer_span;
use crate::reader::agent_common::{drop_agent_tail, is_agent_empty_prompt, is_agent_footer_hint, is_dim_placeholder};
use crate::reader::claude::{self, input_box_span, is_queue_edit_hint};
use crate::reader::common::{is_border, strip_left, trim_right, trim_spaces};
use crate::reader::input::{ReaderLimits, TerminalLine, TerminalLines, clamp_utf8};
use crate::reader::line_format::TailCard;
use crate::reader::prompt_suggestion::{extract_dim_prompt_suggestion, is_all_dim_suggestion_span};
use crate::reader::start_screen::StartScreen;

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

/// Access label visible beside a live terminal input field. A program can
/// draw any label. Never use it to authorize an action or infer other choices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentModeLabel {
    Manual,
    Auto,
    Plan,
}

/// Independent observations from one bounded read of the composer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentControls {
    pub input_field: AgentInputField,
    /// Absent when the current screen does not show a complete known control.
    pub mode_label: Option<AgentModeLabel>,
    /// Untrusted dim prompt suggestion visible inside an empty input box on
    /// the current screen, if any. Never auto-submitted.
    pub prompt_suggestion: Option<String>,
    /// Set by the caller, because it applies only to a document without a conversation form.
    pub start_screen: StartScreen,
}

/// Observe the agent's own terminal input field at the tail of `input`.
#[must_use]
pub fn extract_agent_input_field(kind: AgentKind, input: &TerminalLines) -> AgentInputField {
    extract_agent_controls(kind, input, input.lines.len()).input_field
}

/// Read the input field and the label on the current screen. `screen_start` is
/// the first logical row that starts on screen rather than in scrollback.
#[must_use]
pub fn extract_agent_controls(kind: AgentKind, input: &TerminalLines, screen_start: usize) -> AgentControls {
    if input.lines.is_empty() {
        return AgentControls::default();
    }
    let slice_start = input.lines.len().saturating_sub(ReaderLimits::MAX_PARSED_LINES);
    let terminal_slice = &input.lines[slice_start..];
    let plain_slice: Vec<String> = terminal_slice
        .iter()
        .map(|line| trim_right(clamp_utf8(&line.text, ReaderLimits::MAX_LINE_BYTES)))
        .collect();

    let mut mode_label = None;
    let (input_field, prompt_suggestion) = match kind {
        AgentKind::Claude => {
            let Some((upper, lower)) = input_box_span(&plain_slice, terminal_slice) else {
                return AgentControls::default();
            };
            let on_screen = slice_start + upper >= screen_start;
            if on_screen {
                mode_label = claude::mode_label(terminal_slice, &plain_slice, upper, lower);
            }
            let footer_is_busy = plain_slice[(lower + 1)..plain_slice.len().min(lower + 4)]
                .iter()
                .any(|row| row.to_ascii_lowercase().contains("esc to interrupt"));
            extract_claude_input_field(
                &terminal_slice[upper + 1..lower],
                &plain_slice[upper + 1..lower],
                on_screen,
                !footer_is_busy,
            )
        }
        AgentKind::Codex => extract_codex_input_field(terminal_slice, &plain_slice, slice_start, screen_start),
        AgentKind::Agy | AgentKind::Grok => {
            extract_line_agent_input_field(kind, terminal_slice, &plain_slice, slice_start, screen_start)
        }
        AgentKind::Pi => (extract_pi_input_field(terminal_slice, &plain_slice), None),
        AgentKind::OpenCode | AgentKind::KiloCode => (AgentInputField::Unavailable, None),
    };
    AgentControls {
        input_field,
        mode_label,
        prompt_suggestion,
        start_screen: StartScreen::Other,
    }
}

fn extract_claude_input_field(
    draft_terms: &[TerminalLine],
    draft: &[String],
    on_screen: bool,
    allow_inverse_cursor: bool,
) -> (AgentInputField, Option<String>) {
    let (Some(first_term), Some(first_plain)) = (draft_terms.first(), draft.first()) else {
        return (AgentInputField::Unavailable, None);
    };
    let first_body = strip_prompt_lead(first_plain, '❯');
    let cont_plain = &draft[1..];
    if draft.len() == 1 && (trim_spaces(first_body).is_empty() || is_queue_edit_hint(first_term)) {
        return (AgentInputField::Empty, None);
    }
    let dimmed: Vec<TerminalLine> = draft_terms.iter().map(claude::with_dim_field_hint).collect();
    let (Some(first_term), Some(cont_terms)) = (dimmed.first(), dimmed.get(1..)) else {
        return (AgentInputField::Unavailable, None);
    };
    if is_all_dim_suggestion_span(first_term, cont_terms, allow_inverse_cursor) {
        let suggestion = on_screen
            .then(|| {
                extract_dim_prompt_suggestion(
                    AgentKind::Claude,
                    first_term,
                    first_body,
                    cont_terms,
                    cont_plain,
                    2,
                    allow_inverse_cursor,
                )
            })
            .flatten();
        return (AgentInputField::Empty, suggestion);
    }
    if draft.len() == 1 && is_dim_placeholder(first_term) {
        return (AgentInputField::Empty, None);
    }
    (collect_field_lines(first_body, cont_plain, 2), None)
}

fn extract_codex_input_field(
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    slice_start: usize,
    screen_start: usize,
) -> (AgentInputField, Option<String>) {
    let Some(span) = locate_codex_composer_span(terminal_slice, plain_slice) else {
        return (AgentInputField::Unavailable, None);
    };
    if let Some(search) = open_search(&terminal_slice[span.box_end..], &plain_slice[span.box_end..]) {
        // The keys go to the search, not to the box. Its text blocks each input for an empty box or for a known text.
        return (collect_field_lines(search, &[], 2), None);
    }
    let first_plain = &plain_slice[span.prompt_idx];
    let first_term = &terminal_slice[span.prompt_idx];
    let cont_terms = &terminal_slice[(span.prompt_idx + 1)..span.content_end];
    let cont_plain = &plain_slice[(span.prompt_idx + 1)..span.content_end];
    let has_continuations = !cont_plain.is_empty();
    if !has_continuations && is_agent_empty_prompt(first_plain) {
        return (AgentInputField::Empty, None);
    }
    let shown = trim_spaces(first_plain);
    let marker = special_field_marker(shown).unwrap_or('›');
    let first_body = strip_prompt_lead(shown, marker);
    if marker == '!' {
        // The program keeps the `!` of a shell command outside the text.
        return (collect_field_lines(&format!("!{first_body}"), cont_plain, 2), None);
    }
    if is_all_dim_suggestion_span(first_term, cont_terms, true) {
        let on_screen = slice_start + span.prompt_idx >= screen_start;
        let suggestion = on_screen
            .then(|| {
                extract_dim_prompt_suggestion(
                    AgentKind::Codex,
                    first_term,
                    first_body,
                    cont_terms,
                    cont_plain,
                    2,
                    true,
                )
            })
            .flatten();
        return (AgentInputField::Empty, suggestion);
    }
    if !has_continuations && is_dim_placeholder(first_term) {
        return (AgentInputField::Empty, None);
    }
    (collect_field_lines(first_body, cont_plain, 2), None)
}

fn extract_line_agent_input_field(
    kind: AgentKind,
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    slice_start: usize,
    screen_start: usize,
) -> (AgentInputField, Option<String>) {
    if TailCard::read(kind, terminal_slice, plain_slice)
        .proved_start()
        .is_some()
    {
        return (AgentInputField::Unavailable, None);
    }
    let body_end = drop_agent_tail(terminal_slice, plain_slice, kind);
    let tail_plain = &plain_slice[body_end..];
    let tail_term = &terminal_slice[body_end..];
    let glyphs: &[char] = match kind {
        AgentKind::Agy => &['>'],
        AgentKind::Grok => &['❯', '>'],
        _ => return (AgentInputField::Unavailable, None),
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
        return (AgentInputField::Unavailable, None);
    };
    let first_plain = strip_left(&tail_plain[prompt_rel], 2);
    let first_term = &tail_term[prompt_rel];
    let first_body = strip_prompt_lead(first_plain, glyph);
    let mut cont_end = prompt_rel + 1;
    while cont_end < tail_plain.len() {
        let line = &tail_plain[cont_end];
        if line.is_empty() || is_border(line) || !line.starts_with("  ") || is_agent_footer_hint(line, kind) {
            break;
        }
        cont_end += 1;
    }
    let cont_terms = &tail_term[(prompt_rel + 1)..cont_end];
    let cont_plain = &tail_plain[(prompt_rel + 1)..cont_end];
    if cont_plain.is_empty() && is_agent_empty_prompt(first_plain) {
        return (AgentInputField::Empty, None);
    }
    if is_all_dim_suggestion_span(first_term, cont_terms, true) {
        let on_screen = slice_start + body_end + prompt_rel >= screen_start;
        let suggestion = on_screen
            .then(|| extract_dim_prompt_suggestion(kind, first_term, first_body, cont_terms, cont_plain, 2, true))
            .flatten();
        return (AgentInputField::Empty, suggestion);
    }
    if is_dim_placeholder(first_term) {
        return (AgentInputField::Empty, None);
    }
    (collect_field_lines(first_body, cont_plain, 2), None)
}

fn extract_pi_input_field(terminal_slice: &[TerminalLine], plain_slice: &[String]) -> AgentInputField {
    if TailCard::read(AgentKind::Pi, terminal_slice, plain_slice)
        .proved_start()
        .is_some()
    {
        return AgentInputField::Unavailable;
    }
    let Some((upper, lower)) = pi_composer_span(terminal_slice, plain_slice) else {
        return AgentInputField::Unavailable;
    };
    let rows = &plain_slice[(upper + 1)..lower];
    let Some((first, rest)) = rows.split_first() else {
        return AgentInputField::Empty;
    };
    collect_field_lines(strip_left(first, 1), rest, 1)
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
    let mut text = String::new();
    let mut line_count = 0usize;
    for (idx, line) in lines.iter().enumerate() {
        if idx > 0 {
            if text.len() >= ReaderLimits::MAX_TEXT_BYTES {
                break;
            }
            text.push('\n');
        }
        line_count += 1;
        for ch in line.chars() {
            if ch.is_control() && ch != '\t' {
                continue;
            }
            let len = ch.len_utf8();
            if text.len().saturating_add(len) > ReaderLimits::MAX_TEXT_BYTES {
                break;
            }
            text.push(ch);
        }
    }
    if trim_spaces(&text).is_empty() {
        return AgentInputField::Empty;
    }
    AgentInputField::NonEmpty {
        text,
        line_count: line_count.max(1),
    }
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
            BlockBody::Divider(label) => assert_eq!(label, "Conversation interrupted"),
            other => panic!("expected the interruption divider after Stop, got {other:?}"),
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

    #[test]
    fn forged_input_field_strips_control_bytes_and_escape_sequences() {
        let border =
            "\x1b[38;2;136;136;136m────────────────────────────────────────────────────────────────────────────────";
        let footer = "\x1b[39m  ⏸ plan mode on (shift+tab to cycle)";

        // Forged Claude input box carrying raw C0/DEL/C1 control bytes (no ESC on line,
        // exercising TerminalLine::from_raw's non-ESC fast path) and a second line with
        // ANSI SGR, OSC 8, and bracketed-paste breakout sequences.
        let forged_claude = TerminalLines::from_raw_lines(
            0,
            [
                "\x1b[39m● Previous reply",
                "",
                border,
                "❯\u{00A0}safe\x00\x07\x15\r\x7f\u{0085}text",
                "  \x1b[31mred\x1b[0m \x1b]8;;https://example.com\x07link\x1b]8;;\x07 \x1b[201~\r",
                border,
                footer,
            ],
        );
        let AgentInputField::NonEmpty { text, line_count } =
            extract_agent_input_field(AgentKind::Claude, &forged_claude)
        else {
            panic!("expected NonEmpty for forged Claude input box");
        };
        assert_eq!(line_count, 2);
        assert!(
            !text.contains('\x1b'),
            "extracted text must not contain ESC bytes: {text:?}"
        );
        assert!(
            !text.chars().any(|c| c.is_control() && c != '\n' && c != '\t'),
            "extracted text must not contain C0/DEL/C1 control characters: {text:?}"
        );
        assert_eq!(text, "safetext\nred link");

        // Control-bytes-only forged field collapses to Empty rather than NonEmpty.
        let control_only = TerminalLines::from_raw_lines(
            0,
            [
                "\x1b[39m● Previous reply",
                "",
                border,
                "❯\u{00A0}\x00\x07\x15\r\x7f\u{0085}",
                border,
                footer,
            ],
        );
        assert_eq!(
            extract_agent_input_field(AgentKind::Claude, &control_only),
            AgentInputField::Empty
        );
    }

    #[test]
    fn forged_oversized_input_field_stays_bounded_by_reader_limits() {
        use crate::reader::ReaderLimits;

        let border = "────────────────────────────────────────────────────────────────────────────────";
        let footer = "  ⏸ plan mode on (shift+tab to cycle)";

        // Box sitting above the MAX_PARSED_LINES window is outside the scan bound -> Unavailable.
        let mut far_above = vec![
            "● Previous reply".to_owned(),
            String::new(),
            border.to_owned(),
            "❯\u{00A0}old forged text".to_owned(),
            border.to_owned(),
            footer.to_owned(),
        ];
        far_above.extend((0..(ReaderLimits::MAX_PARSED_LINES + 50)).map(|i| format!("plain output line {i}")));
        let above_lines = TerminalLines::from_raw_lines(0, far_above.iter().map(String::as_str));
        assert_eq!(
            extract_agent_input_field(AgentKind::Claude, &above_lines),
            AgentInputField::Unavailable
        );

        // Huge forged input box exceeding MAX_TEXT_BYTES (within the 64-line box scan cap)
        // is capped at ReaderLimits::MAX_TEXT_BYTES.
        let wide_row = format!("  {}", "a".repeat(16_000));
        let mut huge = vec![
            "● Previous reply".to_owned(),
            String::new(),
            border.to_owned(),
            format!("❯\u{00A0}{}", "b".repeat(16_000)),
        ];
        huge.extend((0..20).map(|_| wide_row.clone()));
        huge.push(border.to_owned());
        huge.push(footer.to_owned());
        let huge_lines = TerminalLines::from_raw_lines(0, huge.iter().map(String::as_str));
        let AgentInputField::NonEmpty { text, .. } = extract_agent_input_field(AgentKind::Claude, &huge_lines) else {
            panic!("expected NonEmpty for oversized forged input box");
        };
        assert_eq!(text.len(), ReaderLimits::MAX_TEXT_BYTES);

        // Input box taller than the 64-line scan cap fails closed to Unavailable.
        let mut too_tall = vec![
            "● Previous reply".to_owned(),
            String::new(),
            border.to_owned(),
            "❯\u{00A0}top line".to_owned(),
        ];
        too_tall.extend((0..65).map(|i| format!("  row {i}")));
        too_tall.push(border.to_owned());
        too_tall.push(footer.to_owned());
        let tall_lines = TerminalLines::from_raw_lines(0, too_tall.iter().map(String::as_str));
        assert_eq!(
            extract_agent_input_field(AgentKind::Claude, &tall_lines),
            AgentInputField::Unavailable
        );
    }

    #[test]
    fn unproved_and_unsupported_input_fields_return_unavailable() {
        let empty = TerminalLines::from_raw_lines(0, std::iter::empty::<&str>());
        for kind in [
            AgentKind::Claude,
            AgentKind::Codex,
            AgentKind::Agy,
            AgentKind::Grok,
            AgentKind::OpenCode,
            AgentKind::KiloCode,
            AgentKind::Pi,
        ] {
            assert_eq!(extract_agent_input_field(kind, &empty), AgentInputField::Unavailable);
        }

        let plain = TerminalLines::from_raw_lines(0, ["● Normal agent output", "No input box here."]);
        for kind in [
            AgentKind::Claude,
            AgentKind::Codex,
            AgentKind::Agy,
            AgentKind::Grok,
            AgentKind::OpenCode,
            AgentKind::KiloCode,
            AgentKind::Pi,
        ] {
            assert_eq!(extract_agent_input_field(kind, &plain), AgentInputField::Unavailable);
        }
    }

    #[test]
    fn prompt_suggestions_extract_for_claude_codex_and_agy_while_keeping_input_empty() {
        use super::extract_agent_controls;

        let border =
            "\x1b[38;2;136;136;136m────────────────────────────────────────────────────────────────────────────────";
        let footer = "\x1b[39m  ? for shortcuts";

        // Claude Code: inverse cursor on cell 0 + dim rest + wrapped dim continuation.
        let claude_wrapped = TerminalLines::from_raw_lines(
            0,
            [
                "\x1b[39m● Previous reply",
                "",
                border,
                "\x1b[38;2;153;153;153m❯\u{00A0}\x1b[39;7mR\x1b[27;2mun the workspace tests\x1b[0m",
                "  \x1b[2mand report any failing crate\x1b[0m",
                border,
                footer,
            ],
        );
        let controls = extract_agent_controls(AgentKind::Claude, &claude_wrapped, 0);
        assert_eq!(controls.input_field, AgentInputField::Empty);
        assert_eq!(
            controls.prompt_suggestion.as_deref(),
            Some("Run the workspace tests and report any failing crate")
        );

        // Off-screen input box (screen_start past box top) withholds prompt_suggestion.
        let off_screen = extract_agent_controls(AgentKind::Claude, &claude_wrapped, 3);
        assert_eq!(off_screen.input_field, AgentInputField::Empty);
        assert_eq!(off_screen.prompt_suggestion, None);

        // Claude Code static rotating tip stays Empty with no prompt suggestion.
        let claude_tip = TerminalLines::from_raw_lines(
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
        let tip_controls = extract_agent_controls(AgentKind::Claude, &claude_tip, 0);
        assert_eq!(tip_controls.input_field, AgentInputField::Empty);
        assert_eq!(tip_controls.prompt_suggestion, None);

        // Codex dim prompt suggestion vs static rotating placeholders.
        let codex_suggestion = TerminalLines::from_raw_lines(
            0,
            [
                "\x1b[1;2m› \x1b[0m\x1b[48;2;53;56;64mHello",
                "\x1b[2m• \x1b[0mHi there.",
                "",
                "\x1b[1m›\x1b[0m \x1b[2mRun cargo test on the harbour crate\x1b[0m",
                "  ? for shortcuts",
            ],
        );
        let codex_controls = extract_agent_controls(AgentKind::Codex, &codex_suggestion, 0);
        assert_eq!(codex_controls.input_field, AgentInputField::Empty);
        assert_eq!(
            codex_controls.prompt_suggestion.as_deref(),
            Some("Run cargo test on the harbour crate")
        );

        for static_example in [
            "\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m",
            "\x1b[1m›\x1b[0m \x1b[2mExplain this codebase\x1b[0m",
            "\x1b[1m›\x1b[0m \x1b[2;3mImplement {feature}\x1b[0m",
            "\x1b[1m›\x1b[0m \x1b[2;3mWrite tests for @filename\x1b[0m",
        ] {
            let codex_static = TerminalLines::from_raw_lines(
                0,
                [
                    "\x1b[1;2m› \x1b[0m\x1b[48;2;53;56;64mHello",
                    "\x1b[2m• \x1b[0mHi there.",
                    "",
                    static_example,
                    "  ? for shortcuts",
                ],
            );
            let codex_static_controls = extract_agent_controls(AgentKind::Codex, &codex_static, 0);
            assert_eq!(codex_static_controls.input_field, AgentInputField::Empty);
            assert_eq!(
                codex_static_controls.prompt_suggestion, None,
                "Codex static placeholder must not become a suggestion: {static_example}"
            );
        }

        // Agy dim prompt suggestion.
        let agy_suggestion = TerminalLines::from_raw_lines(
            0,
            [
                "\x1b[1m> Check the log.\x1b[0m",
                "",
                "  The log is clean.",
                "",
                border,
                "\x1b[94m>\x1b[0m \x1b[2mOpen the harbour checklist\x1b[0m",
                border,
                "? for shortcuts",
            ],
        );
        let agy_controls = extract_agent_controls(AgentKind::Agy, &agy_suggestion, 0);
        assert_eq!(agy_controls.input_field, AgentInputField::Empty);
        assert_eq!(
            agy_controls.prompt_suggestion.as_deref(),
            Some("Open the harbour checklist")
        );
    }

    #[test]
    fn pi_ruled_composer_distinguishes_empty_and_non_empty_drafts() {
        let rule = "────────────────────────────────────────────────────────────────";
        let empty = TerminalLines::from_raw_lines(
            0,
            [
                " Model: sample-reasoner",
                rule,
                "",
                rule,
                "~/work/demo (main)",
                "0.0%/200k (auto)      sample-reasoner • medium",
            ],
        );
        assert_eq!(extract_agent_input_field(AgentKind::Pi, &empty), AgentInputField::Empty);

        let draft = load_fixture("c18-pi-draft.txt");
        assert!(extract_agent_input_field(AgentKind::Pi, &draft).is_non_empty());

        let unpadded_draft = TerminalLines::from_raw_lines(
            0,
            [
                " Model: sample-reasoner",
                rule,
                "settings",
                rule,
                "~/work/demo (main)",
                "11.9%/524k (auto)  (demo-p",
            ],
        );
        assert_eq!(
            extract_agent_input_field(AgentKind::Pi, &unpadded_draft),
            AgentInputField::NonEmpty {
                text: "settings".to_owned(),
                line_count: 1,
            }
        );
    }
}
