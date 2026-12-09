//! Narrow-width (40, 60, 80, 120 columns) re-wrap tests from real Codex and
//! Claude Code recordings, plus negative and differential tests.

use std::fs;
use std::path::PathBuf;

use horizon_conversation::model::{AgentKind, PermissionPromptKind};
use horizon_conversation::reader::{
    CellAttributes, RawBlockContent, RawQuestionForm, RawQuestionState, TerminalCell, TerminalColor, TerminalLine,
    TerminalLines, extract_model_info, read,
};

const WIDTHS: [usize; 4] = [40, 60, 80, 120];

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("terminal")
        .join(name)
}

fn load_recorded_lines(name: &str) -> TerminalLines {
    let raw =
        fs::read_to_string(fixture_path(name)).unwrap_or_else(|err| panic!("failed to read fixture {name}: {err}"));
    let unescaped = raw.replace("\\x1b", "\x1b").replace("\\x20", " ");
    TerminalLines::from_raw_lines(0, unescaped.split('\n'))
}

fn line_to_cells(line: &TerminalLine) -> Vec<TerminalCell> {
    if line.text.is_empty() {
        return Vec::new();
    }
    let mut cells = Vec::with_capacity(line.text.chars().count());
    for run in &line.runs {
        let Some(slice) = line.text.get(run.start..run.end) else {
            continue;
        };
        for ch in slice.chars() {
            cells.push(TerminalCell {
                text: ch.to_string(),
                fg: run.fg,
                bg: run.bg,
                attributes: run.attributes,
                link_uri: run.link_uri.clone(),
            });
        }
    }
    cells
}

fn plain_cells(prefix: &str, fg: TerminalColor, bg: TerminalColor, attributes: CellAttributes) -> Vec<TerminalCell> {
    prefix
        .chars()
        .map(|ch| TerminalCell {
            text: ch.to_string(),
            fg,
            bg,
            attributes,
            link_uri: None,
        })
        .collect()
}

fn is_horizontal_rule(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.chars().count() >= 8
        && trimmed
            .chars()
            .all(|ch| matches!(ch, '─' | '━' | '╌' | '╍' | '┄' | '┅' | '┈' | '┉'))
}

fn is_box_frame_line(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.starts_with('╭')
        || trimmed.starts_with('╰')
        || trimmed.starts_with('┌')
        || trimmed.starts_with('└')
        || (trimmed.starts_with('│') && trimmed.ends_with('│'))
}

#[derive(Clone, Copy)]
enum CodexToolWrapStyle {
    Rail,
    Indent,
}

fn continuation_prefix_for(
    line: &TerminalLine,
    kind: AgentKind,
    codex_tool_wrap: CodexToolWrapStyle,
) -> Vec<TerminalCell> {
    let text = line.text.as_str();
    let trimmed = text.trim_start_matches(' ');
    let lead = text.len() - trimmed.len();
    let first_run = line.runs.first();
    let bg = first_run.map_or(TerminalColor::DefaultBackground, |r| r.bg);

    if kind == AgentKind::Codex && (text.starts_with("• Ran ") || text.starts_with("• Running ")) {
        return match codex_tool_wrap {
            CodexToolWrapStyle::Rail => plain_cells(
                "  │ ",
                TerminalColor::Ansi(8),
                TerminalColor::DefaultBackground,
                CellAttributes::DIM,
            ),
            CodexToolWrapStyle::Indent => plain_cells(
                "  ",
                TerminalColor::DefaultForeground,
                TerminalColor::DefaultBackground,
                CellAttributes::NONE,
            ),
        };
    }
    if trimmed.starts_with('⎿') || trimmed.starts_with('└') {
        let spaces = " ".repeat(lead + 2);
        return plain_cells(&spaces, TerminalColor::DefaultForeground, bg, CellAttributes::NONE);
    }
    if trimmed.starts_with("› ") || trimmed.starts_with("❯ ") || trimmed.starts_with("• ") || trimmed.starts_with("● ")
    {
        let spaces = " ".repeat(lead + 2);
        return plain_cells(&spaces, TerminalColor::DefaultForeground, bg, CellAttributes::NONE);
    }
    if trimmed.starts_with("⚠ ") || trimmed.starts_with("∷ ") {
        let fg = line.runs.last().map_or(TerminalColor::DefaultForeground, |r| r.fg);
        let attrs = line.runs.last().map_or(CellAttributes::NONE, |r| r.attributes);
        return plain_cells("  ", fg, bg, attrs);
    }
    if lead >= 2 {
        let spaces = " ".repeat(lead.min(4));
        return plain_cells(&spaces, TerminalColor::DefaultForeground, bg, CellAttributes::NONE);
    }
    Vec::new()
}

/// Re-wrap a recorded logical line stream at `cols` columns in TUI style
/// (word-wrap with explicit continuation rows and hanging indent / Codex rail,
/// preserving exact recorded SGR/OSC8 cell styles).
fn rewrap_recorded(
    input: &TerminalLines,
    cols: usize,
    kind: AgentKind,
    codex_tool_wrap: CodexToolWrapStyle,
) -> TerminalLines {
    let mut out = Vec::with_capacity(input.lines.len());
    for line in &input.lines {
        let cells = line_to_cells(line);
        if cells.len() <= cols {
            out.push(line.clone());
            continue;
        }
        if is_horizontal_rule(&line.text) {
            out.push(TerminalLine::from_cells(&cells[..cols]));
            continue;
        }
        if is_box_frame_line(&line.text) {
            // Keep box edges intact at the target width (trim interior padding,
            // never inventing content).
            let mut clipped = cells[..cols.saturating_sub(1)].to_vec();
            if let Some(last) = cells.last() {
                clipped.push(last.clone());
            }
            out.push(TerminalLine::from_cells(&clipped));
            continue;
        }

        let cont_prefix = continuation_prefix_for(line, kind, codex_tool_wrap);
        let mut cursor = 0usize;
        let mut first_row = true;
        while cursor < cells.len() {
            let prefix_len = if first_row { 0 } else { cont_prefix.len() };
            let budget = cols.saturating_sub(prefix_len).max(1);
            let remaining = cells.len() - cursor;
            let take = if remaining <= budget {
                remaining
            } else {
                // Prefer breaking at the last space within budget (like ratatui/Ink).
                let window = &cells[cursor..cursor + budget];
                window
                    .iter()
                    .rposition(|c| c.text == " ")
                    .filter(|&pos| pos > 0)
                    .map_or(budget, |pos| pos + 1)
            };

            let mut row_cells = Vec::with_capacity(prefix_len + take);
            if !first_row {
                row_cells.extend(cont_prefix.iter().cloned());
            }
            let slice = &cells[cursor..cursor + take];
            let trimmed_end = if cursor + take < cells.len() {
                slice.iter().rposition(|c| c.text != " ").map_or(0, |idx| idx + 1)
            } else {
                slice.len()
            };
            row_cells.extend_from_slice(&slice[..trimmed_end]);
            out.push(TerminalLine::from_cells(&row_cells));

            cursor += take;
            while cursor < cells.len() && cells[cursor].text == " " {
                cursor += 1;
            }
            first_row = false;
        }
    }
    TerminalLines {
        base_line: input.base_line,
        lines: out,
    }
}

fn has_pre_marker(blocks: &[horizon_conversation::reader::RawBlock]) -> bool {
    blocks
        .iter()
        .any(|b| matches!(b.content, RawBlockContent::Agent { is_monospace: true, .. }))
}

fn tool_names(blocks: &[horizon_conversation::reader::RawBlock]) -> Vec<String> {
    blocks
        .iter()
        .filter_map(|b| match &b.content {
            RawBlockContent::Tool { name, .. } => Some(name.clone()),
            _ => None,
        })
        .collect()
}

fn all_agent_text(blocks: &[horizon_conversation::reader::RawBlock]) -> String {
    let mut out = String::new();
    for b in blocks {
        if let RawBlockContent::Agent { paragraphs, .. } = &b.content {
            for p in paragraphs {
                out.push_str(&p.text);
                out.push('\n');
            }
        }
    }
    out
}

#[test]
fn codex_tip_ran_and_footer_hold_at_all_widths_rail_and_indent() {
    let recorded = load_recorded_lines("codex-picture-ran-session.txt");
    let baseline = read(AgentKind::Codex, &recorded);
    assert!(baseline.has_conversation_form);
    assert!(!has_pre_marker(&baseline.blocks), "baseline must have no PreMarker");
    assert_eq!(tool_names(&baseline.blocks), vec!["Explored", "Ran"]);

    for wrap_style in [CodexToolWrapStyle::Rail, CodexToolWrapStyle::Indent] {
        for cols in WIDTHS {
            let wrapped = rewrap_recorded(&recorded, cols, AgentKind::Codex, wrap_style);
            let doc = read(AgentKind::Codex, &wrapped);
            assert!(doc.has_conversation_form, "cols={cols}: lost conversation form");
            assert!(
                !has_pre_marker(&doc.blocks),
                "cols={cols}: wrapped Tip continuation leaked as PreMarker: {:?}",
                doc.blocks.first()
            );
            assert_eq!(
                tool_names(&doc.blocks),
                vec!["Explored", "Ran"],
                "cols={cols}: tool folds diverged"
            );

            let agent_text = all_agent_text(&doc.blocks);
            assert!(
                !agent_text.contains("Station B"),
                "cols={cols}: Ran result hook leaked into agent prose: {agent_text}"
            );
            assert!(
                !agent_text.contains("cmp sample.png"),
                "cols={cols}: wrapped Ran command leaked into agent prose: {agent_text}"
            );
            assert!(
                !agent_text.contains("2 warnings") && !agent_text.contains("for shortcuts"),
                "cols={cols}: wrapped Codex footer leaked into agent prose: {agent_text}"
            );
            assert!(
                !agent_text.contains("Ask Codex to do anything"),
                "cols={cols}: Codex composer leaked into agent prose: {agent_text}"
            );

            let model = extract_model_info(AgentKind::Codex, &wrapped);
            assert_eq!(
                model.as_ref().map(|m| m.model.as_str()),
                Some("GPT-6.2-Sol"),
                "cols={cols}: model chip lost"
            );
        }
    }
}

#[test]
fn codex_permission_and_overlays_hold_at_all_widths() {
    let perm_rec = load_recorded_lines("codex-perm-command-reason.txt");
    for cols in WIDTHS {
        let wrapped = rewrap_recorded(&perm_rec, cols, AgentKind::Codex, CodexToolWrapStyle::Rail);
        let doc = read(AgentKind::Codex, &wrapped);
        let prompt = doc
            .permission_prompt
            .as_ref()
            .unwrap_or_else(|| panic!("cols={cols}: missing Codex permission prompt"));
        assert_eq!(prompt.kind, PermissionPromptKind::Command, "cols={cols}");
        assert_eq!(prompt.environment.as_deref(), Some("local"), "cols={cols}");
        assert!(
            prompt.description.as_deref().is_some_and(|d| d.contains("README.md")),
            "cols={cols}: missing Reason description: {:?}",
            prompt.description
        );
        assert!(
            prompt.code.as_ref().is_some_and(|c| c.text.contains("cat README.md")),
            "cols={cols}: missing command code: {:?}",
            prompt.code
        );
        assert_eq!(prompt.options.len(), 3, "cols={cols}: expected 3 options");
    }

    for fixture in ["codex-model-picker-open.txt", "codex-effort-picker-open.txt"] {
        let rec = load_recorded_lines(fixture);
        for cols in WIDTHS {
            let wrapped = rewrap_recorded(&rec, cols, AgentKind::Codex, CodexToolWrapStyle::Rail);
            let doc = read(AgentKind::Codex, &wrapped);
            let prompt = doc
                .permission_prompt
                .as_ref()
                .unwrap_or_else(|| panic!("{fixture} cols={cols}: missing overlay"));
            assert_eq!(prompt.kind, PermissionPromptKind::AgentOverlay, "{fixture} cols={cols}");
        }
    }
}

#[test]
fn claude_notices_tools_footer_and_permissions_hold_at_all_widths() {
    let tools_rec = load_recorded_lines("claude-notices-and-tools.txt");
    for cols in WIDTHS {
        let wrapped = rewrap_recorded(&tools_rec, cols, AgentKind::Claude, CodexToolWrapStyle::Indent);
        let doc = read(AgentKind::Claude, &wrapped);
        assert!(doc.has_conversation_form, "cols={cols}");
        assert!(
            !has_pre_marker(&doc.blocks),
            "cols={cols}: wrapped Claude start notice leaked as PreMarker: {:?}",
            doc.blocks.first()
        );
        assert!(
            tool_names(&doc.blocks).iter().any(|n| n == "Read"),
            "cols={cols}: collapsed Read tool lost: {:?}",
            tool_names(&doc.blocks)
        );
        let agent_text = all_agent_text(&doc.blocks);
        assert!(
            !agent_text.contains("Fable 5.2") && !agent_text.contains("more notice hidden"),
            "cols={cols}: start notice leaked into prose"
        );
        assert!(
            !agent_text.contains("auto mode on"),
            "cols={cols}: footer leaked into prose"
        );
    }

    let notices_rec = load_recorded_lines("claude-start-notices.txt");
    for cols in WIDTHS {
        let wrapped = rewrap_recorded(&notices_rec, cols, AgentKind::Claude, CodexToolWrapStyle::Indent);
        let doc = read(AgentKind::Claude, &wrapped);
        assert!(
            !has_pre_marker(&doc.blocks),
            "claude-start-notices cols={cols}: leaked PreMarker: {:?}",
            doc.blocks.first()
        );
    }

    let webfetch_rec = load_recorded_lines("claude-webfetch-perm.txt");
    for cols in WIDTHS {
        let wrapped = rewrap_recorded(&webfetch_rec, cols, AgentKind::Claude, CodexToolWrapStyle::Indent);
        let doc = read(AgentKind::Claude, &wrapped);
        let prompt = doc
            .permission_prompt
            .as_ref()
            .unwrap_or_else(|| panic!("webfetch cols={cols}: missing permission prompt"));
        assert_eq!(prompt.kind, PermissionPromptKind::Tool, "webfetch cols={cols}");
        assert_eq!(prompt.target.as_deref(), Some("Fetch"), "webfetch cols={cols}");
        assert!(
            prompt.fields.iter().any(|f| f.label == "url"),
            "webfetch cols={cols}: missing url field: {:?}",
            prompt.fields
        );
    }

    let picker_rec = load_recorded_lines("claude-model-picker-expanded.txt");
    for cols in WIDTHS {
        let wrapped = rewrap_recorded(&picker_rec, cols, AgentKind::Claude, CodexToolWrapStyle::Indent);
        let doc = read(AgentKind::Claude, &wrapped);
        let prompt = doc
            .permission_prompt
            .as_ref()
            .unwrap_or_else(|| panic!("model picker cols={cols}: missing overlay"));
        assert_eq!(prompt.kind, PermissionPromptKind::AgentOverlay, "cols={cols}");
    }

    let compact_rec = load_recorded_lines("claude-after-compact.txt");
    for cols in WIDTHS {
        let wrapped = rewrap_recorded(&compact_rec, cols, AgentKind::Claude, CodexToolWrapStyle::Indent);
        let doc = read(AgentKind::Claude, &wrapped);
        assert!(
            doc.blocks
                .iter()
                .any(|b| matches!(&b.content, RawBlockContent::Divider(label) if label == "Conversation compacted")),
            "compact cols={cols}: missing compacted divider"
        );
        let agent_text = all_agent_text(&doc.blocks);
        assert!(
            !agent_text.contains("Earlier messages are saved in"),
            "compact cols={cols}: saved path leaked into prose"
        );
    }
}

fn trailing_question_form(blocks: &[horizon_conversation::reader::RawBlock]) -> Option<&RawQuestionForm> {
    blocks.iter().rev().find_map(|b| match &b.content {
        RawBlockContent::Question(RawQuestionState::Parsed(form)) => Some(form),
        _ => None,
    })
}

fn trailing_question_state(blocks: &[horizon_conversation::reader::RawBlock]) -> Option<&RawQuestionState> {
    blocks.iter().rev().find_map(|b| match &b.content {
        RawBlockContent::Question(state) => Some(state),
        _ => None,
    })
}

#[test]
fn claude_multi_question_tabs_and_review_hold_at_all_widths() {
    let cases = [
        ("claude-question-mq-open.txt", Some(0usize), Some(1usize), 2usize, false),
        ("claude-question-mq-tab2.txt", Some(1), Some(1), 2, false),
        ("claude-question-mq-after-left.txt", Some(0), Some(1), 2, false),
        ("claude-question-mq-down-tab1.txt", Some(0), Some(2), 2, false),
        ("claude-question-mq-review.txt", Some(2), Some(1), 2, true),
        ("claude-question-multi-open.txt", Some(0), Some(1), 2, false),
        ("claude-question-multi-next.txt", Some(1), Some(1), 3, false),
        ("claude-question-multi-review.txt", Some(3), Some(1), 3, true),
    ];

    for (fixture, expected_active_tab, expected_cursor, expected_tab_count, expect_review) in cases {
        let recorded = load_recorded_lines(fixture);
        let baseline = read(AgentKind::Claude, &recorded);
        let Some(base_form) = trailing_question_form(&baseline.blocks) else {
            panic!("{fixture}: baseline must parse as RawQuestionState::Parsed");
        };
        assert_eq!(
            base_form.tabs.len(),
            expected_tab_count,
            "{fixture}: baseline tab count"
        );
        assert_eq!(
            base_form.active_tab, expected_active_tab,
            "{fixture}: baseline active_tab"
        );
        assert_eq!(base_form.cursor_number, expected_cursor, "{fixture}: baseline cursor");
        assert_eq!(base_form.review.is_some(), expect_review, "{fixture}: baseline review");

        for cols in WIDTHS {
            let wrapped = rewrap_recorded(&recorded, cols, AgentKind::Claude, CodexToolWrapStyle::Indent);
            let doc = read(AgentKind::Claude, &wrapped);
            let Some(form) = trailing_question_form(&doc.blocks) else {
                panic!(
                    "{fixture} cols={cols}: expected Parsed question card, got {:?}",
                    trailing_question_state(&doc.blocks)
                );
            };
            assert_eq!(form.tabs, base_form.tabs, "{fixture} cols={cols}: tab strip diverged");
            assert_eq!(
                form.active_tab, expected_active_tab,
                "{fixture} cols={cols}: active_tab lost"
            );
            assert_eq!(
                form.cursor_number, expected_cursor,
                "{fixture} cols={cols}: cursor_number lost"
            );
            assert_eq!(
                form.review, base_form.review,
                "{fixture} cols={cols}: review answers diverged"
            );
            assert_eq!(
                form.options.len(),
                base_form.options.len(),
                "{fixture} cols={cols}: option count diverged"
            );
            for opt in &form.options {
                let lower = opt.description.to_lowercase();
                assert!(
                    !lower.contains("to navigate") && !lower.contains("to switch") && !lower.contains("esc to cancel"),
                    "{fixture} cols={cols}: wrapped footer leaked into option description: {:?}",
                    opt.description
                );
            }
            let agent_text = all_agent_text(&doc.blocks);
            assert!(
                !agent_text.contains("to navigate") && !agent_text.contains("←/→ to switch"),
                "{fixture} cols={cols}: wrapped question footer leaked into agent prose"
            );
        }
    }
}

#[test]
fn negative_real_prose_and_quotes_are_never_dropped_or_reclassified() {
    // 1. Codex: Tip: inside agent prose is preserved.
    let codex_tip_prose = TerminalLines::from_raw_lines(
        0,
        [
            "› Give me a tip",
            "",
            "• Here is a tip:",
            "  Tip: Always check low tide times before walking out to the outer",
            "  rocks along the kelp bed.",
        ],
    );
    let doc = read(AgentKind::Codex, &codex_tip_prose);
    let text = all_agent_text(&doc.blocks);
    assert!(text.contains("Tip: Always check low tide"));
    assert!(text.contains("rocks along the kelp bed."));

    // 2. Codex: A quote after a blank line following a Ran tool stays a Quote,
    // never swallowed into the tool.
    let codex_quote_after_blank = TerminalLines::from_raw_lines(
        0,
        [
            "› Run ls",
            "",
            "\x1b[1m\x1b[38;5;2m•\x1b[0m \x1b[1mRan\x1b[0m \x1b[38;2;137;180;250mls\x1b[39m",
            "",
            "  │ Quoted observation after blank line.",
        ],
    );
    let doc = read(AgentKind::Codex, &codex_quote_after_blank);
    let text = all_agent_text(&doc.blocks);
    assert!(
        text.contains("Quoted observation after blank line."),
        "quote after blank line must not be swallowed into Ran tool: {text}"
    );

    // 3. Codex: Plain agent prose starting with a verb ("• Updated ...") followed
    // by a quote is never reclassified as a tool.
    let codex_prose_verb = TerminalLines::from_raw_lines(
        0,
        [
            "› What changed?",
            "",
            "\x1b[2m• \x1b[0mUpdated the tide notes with the new reading.",
            "  │ Low tide was 5 cm at 05:00.",
        ],
    );
    let doc = read(AgentKind::Codex, &codex_prose_verb);
    assert!(tool_names(&doc.blocks).is_empty(), "plain prose must not become a tool");
    let text = all_agent_text(&doc.blocks);
    assert!(text.contains("Updated the tide notes"));
    assert!(text.contains("Low tide was 5 cm"));

    // 4. Claude: Start-screen notice text inside an agent reply or code fence is preserved.
    let claude_quoted_notice = TerminalLines::from_raw_lines(
        0,
        [
            "❯ Quote the notice",
            "",
            "● Here is the text:",
            "  Fable 5.2 is here for your longest and toughest coding tasks.",
            "  Switch with /model.",
            "  1 more notice hidden (ctrl+o to expand)",
            "",
            "  ```",
            "  Read 1 file, listed 1 directory",
            "  (ctrl+o to expand)",
            "  ```",
        ],
    );
    let doc = read(AgentKind::Claude, &claude_quoted_notice);
    let text = all_agent_text(&doc.blocks);
    assert!(text.contains("Fable 5.2"));
    assert!(text.contains("1 more notice hidden"));
    assert!(text.contains("Read 1 file, listed 1 directory"));
}

#[test]
fn differential_120_cols_matches_unwrapped_recordings() {
    for (kind, fixture) in [
        (AgentKind::Codex, "codex-picture-ran-session.txt"),
        (AgentKind::Codex, "codex-perm-command-reason.txt"),
        (AgentKind::Claude, "claude-notices-and-tools.txt"),
        (AgentKind::Claude, "claude-webfetch-perm.txt"),
        (AgentKind::Claude, "claude-question-mq-open.txt"),
        (AgentKind::Claude, "claude-question-mq-review.txt"),
        (AgentKind::Claude, "claude-question-multi-review.txt"),
    ] {
        let recorded = load_recorded_lines(fixture);
        let unwrapped = read(kind, &recorded);
        let at_120 = read(kind, &rewrap_recorded(&recorded, 120, kind, CodexToolWrapStyle::Rail));
        assert_eq!(
            unwrapped.has_conversation_form, at_120.has_conversation_form,
            "{fixture}: has_conversation_form diverged at 120 cols"
        );
        assert_eq!(
            tool_names(&unwrapped.blocks),
            tool_names(&at_120.blocks),
            "{fixture}: tool names diverged at 120 cols"
        );
        assert_eq!(
            unwrapped.permission_prompt.as_ref().map(|p| p.kind),
            at_120.permission_prompt.as_ref().map(|p| p.kind),
            "{fixture}: permission prompt kind diverged at 120 cols"
        );
        assert_eq!(
            trailing_question_state(&unwrapped.blocks),
            trailing_question_state(&at_120.blocks),
            "{fixture}: question state diverged at 120 cols"
        );
    }
}
