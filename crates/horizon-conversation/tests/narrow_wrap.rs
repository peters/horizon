//! Narrow-width (40, 60, 80, 120 columns) wrap-flag, structural-rail, negative,
//! and full-manifest differential tests for Codex and Claude Code.

use std::fs;
use std::path::PathBuf;

use horizon_conversation::document::{build, build_from_raw};
use horizon_conversation::model::{AgentKind, ConversationDocument, PermissionPromptKind};
use horizon_conversation::reader::{
    CellAttributes, RawBlock, RawBlockContent, RawDocument, RawQuestionForm, RawQuestionState, TerminalCell,
    TerminalColor, TerminalLine, TerminalLines, extract_model_info, read,
};
use serde::Deserialize;

const WIDTHS: [usize; 4] = [40, 60, 80, 120];

#[derive(Deserialize)]
struct ManifestEntry {
    file: String,
    expected: String,
    agent_kind: String,
    #[serde(default)]
    options: ManifestOptions,
}

#[derive(Default, Deserialize)]
struct ManifestOptions {
    #[serde(rename = "baseLineNo", default)]
    base_line_no: u64,
    #[serde(rename = "viewStateCols")]
    view_state_cols: Option<usize>,
}

fn fixtures_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures")
}

fn load_recorded_lines(name: &str) -> TerminalLines {
    load_recorded_lines_with_opts(name, 0, None)
}

fn load_recorded_lines_with_opts(name: &str, base_line: u64, view_state_cols: Option<usize>) -> TerminalLines {
    let path = fixtures_root().join("terminal").join(name);
    let raw = fs::read_to_string(&path).unwrap_or_else(|err| panic!("failed to read fixture {name}: {err}"));
    let unescaped = raw.replace("\\x1b", "\x1b").replace("\\x20", " ");
    let raw_lines: Vec<&str> = unescaped.split('\n').collect();
    if let Some(cols) = view_state_cols {
        TerminalLines::from_raw_lines_cols(base_line, cols, raw_lines)
    } else {
        TerminalLines::from_raw_lines(base_line, raw_lines)
    }
}

fn parse_agent_kind(name: &str) -> Option<AgentKind> {
    match name {
        "claude" => Some(AgentKind::Claude),
        "codex" => Some(AgentKind::Codex),
        "openCode" => Some(AgentKind::OpenCode),
        "agy" => Some(AgentKind::Agy),
        "kiloCode" => Some(AgentKind::KiloCode),
        "pi" => Some(AgentKind::Pi),
        "grok" => Some(AgentKind::Grok),
        _ => None,
    }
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

/// Re-wrap each logical line at `cols` cells exactly as a terminal grid
/// (`WRAPLINE`) would: every physical row except the last row of a logical line
/// carries `with_wrapped(true)`, preserving exact cell styles and links.
fn soft_wrap_recorded(input: &TerminalLines, cols: usize) -> TerminalLines {
    let mut out = Vec::with_capacity(input.lines.len());
    for line in &input.lines {
        let cells = line_to_cells(line);
        if cells.len() <= cols {
            out.push(line.clone());
            continue;
        }
        let mut start = 0;
        while start < cells.len() {
            let end = (start + cols).min(cells.len());
            let wrapped = end < cells.len();
            out.push(TerminalLine::from_cells(&cells[start..end]).with_wrapped(wrapped));
            start = end;
        }
    }
    TerminalLines {
        base_line: input.base_line,
        lines: out,
    }
}

/// Re-wrap a Codex recording at `cols` where `• Ran ` / `• Running ` headers
/// emit explicit `  │ ` rail continuation rows (`with_wrapped(false)`) and all
/// other lines soft-wrap with `with_wrapped(true)`.
fn wrap_codex_ran_with_rail(input: &TerminalLines, cols: usize) -> TerminalLines {
    let rail = plain_cells(
        "  │ ",
        TerminalColor::Ansi(8),
        TerminalColor::DefaultBackground,
        CellAttributes::DIM,
    );
    let mut out = Vec::with_capacity(input.lines.len());
    for line in &input.lines {
        let cells = line_to_cells(line);
        if cells.len() <= cols {
            out.push(line.clone());
            continue;
        }
        if line.text.starts_with("• Ran ") || line.text.starts_with("• Running ") {
            let mut cursor = 0usize;
            let mut first = true;
            while cursor < cells.len() {
                let prefix_len = if first { 0 } else { rail.len() };
                let budget = cols.saturating_sub(prefix_len).max(1);
                let remaining = cells.len() - cursor;
                let take = if remaining <= budget {
                    remaining
                } else {
                    cells[cursor..cursor + budget]
                        .iter()
                        .rposition(|c| c.text == " ")
                        .filter(|&pos| pos > 0)
                        .map_or(budget, |pos| pos + 1)
                };
                let mut row_cells = Vec::with_capacity(prefix_len + take);
                if !first {
                    row_cells.extend(rail.iter().cloned());
                }
                let slice = &cells[cursor..cursor + take];
                let trimmed_end = if cursor + take < cells.len() {
                    slice.iter().rposition(|c| c.text != " ").map_or(0, |idx| idx + 1)
                } else {
                    slice.len()
                };
                row_cells.extend_from_slice(&slice[..trimmed_end]);
                out.push(TerminalLine::from_cells(&row_cells).with_wrapped(false));
                cursor += take;
                while cursor < cells.len() && cells[cursor].text == " " {
                    cursor += 1;
                }
                first = false;
            }
            continue;
        }
        let mut start = 0;
        while start < cells.len() {
            let end = (start + cols).min(cells.len());
            let wrapped = end < cells.len();
            out.push(TerminalLine::from_cells(&cells[start..end]).with_wrapped(wrapped));
            start = end;
        }
    }
    TerminalLines {
        base_line: input.base_line,
        lines: out,
    }
}

fn has_pre_marker(blocks: &[RawBlock]) -> bool {
    blocks
        .iter()
        .any(|b| matches!(b.content, RawBlockContent::Agent { is_monospace: true, .. }))
}

fn tool_calls(blocks: &[RawBlock]) -> Vec<(&str, &str)> {
    blocks
        .iter()
        .filter_map(|b| match &b.content {
            RawBlockContent::Tool { name, argument, .. } => Some((name.as_str(), argument.as_str())),
            _ => None,
        })
        .collect()
}

fn tool_names(blocks: &[RawBlock]) -> Vec<String> {
    tool_calls(blocks)
        .into_iter()
        .map(|(name, _)| name.to_owned())
        .collect()
}

fn all_agent_text(blocks: &[RawBlock]) -> String {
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

fn all_result_text(blocks: &[RawBlock]) -> String {
    let mut out = String::new();
    for b in blocks {
        if let RawBlockContent::Result { plain_lines, .. } = &b.content {
            for line in plain_lines {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    out
}

fn trailing_question_form(blocks: &[RawBlock]) -> Option<&RawQuestionForm> {
    blocks.iter().rev().find_map(|b| match &b.content {
        RawBlockContent::Question(RawQuestionState::Parsed(form)) => Some(form),
        _ => None,
    })
}

fn trailing_question_state(blocks: &[RawBlock]) -> Option<&RawQuestionState> {
    blocks.iter().rev().find_map(|b| match &b.content {
        RawBlockContent::Question(state) => Some(state),
        _ => None,
    })
}

#[test]
fn codex_tip_ran_explored_and_footer_hold_at_all_widths() {
    for fixture in ["codex-picture-ran-session.txt", "codex-tool-rows.txt"] {
        let recorded = load_recorded_lines(fixture);
        let baseline = read(AgentKind::Codex, &recorded);
        assert!(baseline.has_conversation_form, "{fixture}: baseline form");
        assert!(!has_pre_marker(&baseline.blocks), "{fixture}: baseline PreMarker");
        assert!(
            tool_names(&baseline.blocks).iter().any(|n| n == "Explored"),
            "{fixture}: expected Explored group"
        );

        for cols in WIDTHS {
            for (mode, wrapped) in [
                ("soft_wrap", soft_wrap_recorded(&recorded, cols)),
                ("codex_rail", wrap_codex_ran_with_rail(&recorded, cols)),
            ] {
                let doc = read(AgentKind::Codex, &wrapped);
                assert!(doc.has_conversation_form, "{fixture} {mode} cols={cols}: lost form");
                assert!(
                    !has_pre_marker(&doc.blocks),
                    "{fixture} {mode} cols={cols}: wrapped Tip leaked as PreMarker"
                );
                assert_eq!(
                    tool_names(&doc.blocks),
                    tool_names(&baseline.blocks),
                    "{fixture} {mode} cols={cols}: tool folds diverged"
                );
                let agent_text = all_agent_text(&doc.blocks);
                assert!(
                    !agent_text.contains("Station B") && !agent_text.contains("cmp sample.png"),
                    "{fixture} {mode} cols={cols}: Ran command or result leaked into prose"
                );
                assert!(
                    !agent_text.contains("for shortcuts") && !agent_text.contains("Ask Codex to do anything"),
                    "{fixture} {mode} cols={cols}: footer or composer leaked into prose"
                );
                assert_eq!(
                    extract_model_info(AgentKind::Codex, &wrapped),
                    extract_model_info(AgentKind::Codex, &recorded),
                    "{fixture} {mode} cols={cols}: model chip diverged"
                );
            }
        }
    }
}

#[test]
fn codex_edited_added_deleted_diffs_and_ran_indented_output_stay_visible_at_all_widths() {
    // 1. Styled Codex Edited / Added / Deleted headers followed by 4-space diff
    //    rows without a `└` hook: diff rows must stay content, never folded into
    //    the tool argument.
    let patch_session = TerminalLines::from_raw_lines(
        0,
        [
            "› Apply the patch to src/lib.rs, add src/tide.rs, and remove src/old.rs.",
            "",
            "\x1b[1m\x1b[38;5;2m•\x1b[0m \x1b[1mEdited\x1b[0m \x1b[38;2;137;180;250msrc/lib.rs\x1b[39m (\x1b[38;5;2m+1\x1b[39m \x1b[38;5;1m-1\x1b[39m)",
            "    1 -let zone = \"high\";",
            "    1 +let zone = \"low\";",
            "",
            "\x1b[1m\x1b[38;5;2m•\x1b[0m \x1b[1mAdded\x1b[0m \x1b[38;2;137;180;250msrc/tide.rs\x1b[39m (\x1b[38;5;2m+2\x1b[39m \x1b[38;5;1m-0\x1b[39m)",
            "    1 +pub fn low_tide_cm() -> i32 {",
            "    2 +    5",
            "    3 +}",
            "",
            "\x1b[1m\x1b[38;5;1m•\x1b[0m \x1b[1mDeleted\x1b[0m \x1b[38;2;137;180;250msrc/old.rs\x1b[39m (\x1b[38;5;2m+0\x1b[39m \x1b[38;5;1m-2\x1b[39m)",
            "    1 -pub fn legacy() {}",
            "    2 -// unused helper",
            "",
            "\x1b[2m• \x1b[0mUpdated all three files.",
        ],
    );

    // 2. Styled Codex Ran command followed directly by bare indented real output
    //    (no `└` hook, no `  │ ` rail, wrapped = false): indented output must
    //    never be folded into the tool argument.
    let ran_indented_output = TerminalLines::from_raw_lines(
        0,
        [
            "› Print tide readings",
            "",
            "\x1b[1m\x1b[38;5;2m•\x1b[0m \x1b[1mRan\x1b[0m \x1b[38;2;137;180;250mprintf\x1b[38;2;205;214;244m '  low 5cm\\n  high 92cm\\n'\x1b[39m",
            "  low 5cm",
            "  high 92cm",
            "",
            "\x1b[2m• \x1b[0mDone.",
        ],
    );

    for cols in WIDTHS {
        let wrapped_patch = soft_wrap_recorded(&patch_session, cols);
        let doc = read(AgentKind::Codex, &wrapped_patch);
        let tools = tool_calls(&doc.blocks);
        assert_eq!(
            tools,
            vec![
                ("Edited", "src/lib.rs (+1 -1)"),
                ("Added", "src/tide.rs (+2 -0)"),
                ("Deleted", "src/old.rs (+0 -2)"),
            ],
            "cols={cols}: diff rows were folded into tool header arguments: {tools:?}"
        );
        let agent_text = all_agent_text(&doc.blocks);
        assert!(
            agent_text.contains("let zone = \"high\";") && agent_text.contains("let zone = \"low\";"),
            "cols={cols}: Edited diff rows disappeared from content: {agent_text}"
        );
        assert!(
            agent_text.contains("pub fn low_tide_cm()"),
            "cols={cols}: Added diff rows disappeared from content: {agent_text}"
        );
        assert!(
            agent_text.contains("pub fn legacy()"),
            "cols={cols}: Deleted diff rows disappeared from content: {agent_text}"
        );

        let wrapped_ran = soft_wrap_recorded(&ran_indented_output, cols);
        let ran_doc = read(AgentKind::Codex, &wrapped_ran);
        let ran_tools = tool_calls(&ran_doc.blocks);
        assert_eq!(
            ran_tools,
            vec![("Ran", "printf '  low 5cm\\n  high 92cm\\n'")],
            "cols={cols}: bare indented output was folded into Ran tool argument: {ran_tools:?}"
        );
        let ran_text = all_agent_text(&ran_doc.blocks);
        assert!(
            ran_text.contains("low 5cm") && ran_text.contains("high 92cm"),
            "cols={cols}: bare indented output disappeared from content: {ran_text}"
        );
    }
}

#[test]
fn codex_permission_and_overlays_hold_at_all_widths() {
    let perm_rec = load_recorded_lines("codex-perm-command-reason.txt");
    for cols in WIDTHS {
        let wrapped = soft_wrap_recorded(&perm_rec, cols);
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
            let wrapped = soft_wrap_recorded(&rec, cols);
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
fn claude_edit_diff_and_bash_indented_output_hold_at_all_widths() {
    // Real Claude Code recording with `● Update(notes.txt)` + `  ⎿  Added 1 line` + colored diff rows.
    let edit_rec = load_recorded_lines("claude-question-ask-after.txt");
    let edit_base = read(AgentKind::Claude, &edit_rec);
    assert!(
        tool_names(&edit_base.blocks).iter().any(|n| n == "Update"),
        "expected Update tool in claude-question-ask-after.txt"
    );
    assert!(
        all_result_text(&edit_base.blocks).contains("High tide reaches the upper barnacle belt."),
        "expected diff row in Update result"
    );

    // Real Claude Code recording with `● Bash(cp sample.png tide_chart.png && ls -l ...)`
    // and indented multi-line `ls -l` output.
    let bash_rec = load_recorded_lines("claude-picture-bash-session.txt");
    let bash_base = read(AgentKind::Claude, &bash_rec);
    assert!(
        tool_names(&bash_base.blocks).iter().any(|n| n == "Bash"),
        "expected Bash tool in claude-picture-bash-session.txt"
    );
    let bash_base_result = all_result_text(&bash_base.blocks);
    assert!(
        bash_base_result.contains("sample.png") && bash_base_result.contains("tide_chart.png"),
        "expected indented ls -l output in Bash result: {bash_base_result}"
    );

    let edit_base_doc = build(AgentKind::Claude, &edit_rec, None);
    let bash_base_doc = build(AgentKind::Claude, &bash_rec, None);

    for cols in WIDTHS {
        let edit_wrapped = soft_wrap_recorded(&edit_rec, cols);
        let edit_doc = build(AgentKind::Claude, &edit_wrapped, None);
        assert_eq!(edit_doc, edit_base_doc, "claude edit diff diverged at cols={cols}");

        let bash_wrapped = soft_wrap_recorded(&bash_rec, cols);
        let bash_doc = build(AgentKind::Claude, &bash_wrapped, None);
        assert_eq!(
            bash_doc, bash_base_doc,
            "claude bash indented output diverged at cols={cols}"
        );
    }
}

#[test]
fn claude_notices_tools_footer_and_permissions_hold_at_all_widths() {
    for fixture in [
        "claude-notices-and-tools.txt",
        "claude-start-notices.txt",
        "claude-webfetch-perm.txt",
        "claude-model-picker-expanded.txt",
        "claude-after-compact.txt",
    ] {
        let recorded = load_recorded_lines(fixture);
        let baseline = build(AgentKind::Claude, &recorded, None);
        for cols in WIDTHS {
            let wrapped = soft_wrap_recorded(&recorded, cols);
            let doc = build(AgentKind::Claude, &wrapped, None);
            assert_eq!(doc, baseline, "{fixture} cols={cols}: ConversationDocument diverged");
            assert_eq!(
                extract_model_info(AgentKind::Claude, &wrapped),
                extract_model_info(AgentKind::Claude, &recorded),
                "{fixture} cols={cols}: model info diverged"
            );
        }
    }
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
        assert_eq!(base_form.tabs.len(), expected_tab_count, "{fixture}: tab count");
        assert_eq!(base_form.active_tab, expected_active_tab, "{fixture}: active_tab");
        assert_eq!(base_form.cursor_number, expected_cursor, "{fixture}: cursor");
        assert_eq!(base_form.review.is_some(), expect_review, "{fixture}: review");

        for cols in WIDTHS {
            let wrapped = soft_wrap_recorded(&recorded, cols);
            let doc = read(AgentKind::Claude, &wrapped);
            let Some(form) = trailing_question_form(&doc.blocks) else {
                panic!(
                    "{fixture} cols={cols}: expected Parsed question card, got {:?}",
                    trailing_question_state(&doc.blocks)
                );
            };
            assert_eq!(form, base_form, "{fixture} cols={cols}: question form diverged");
        }
    }
}

#[test]
fn negative_indentation_alone_never_folds_or_drops_content() {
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
    //    never swallowed into the tool.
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
    //    by a quote is never reclassified as a tool.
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

    // 4. Codex: 4-space indented rail after Ran (wrong column, not col 2) is
    //    never folded into the tool argument.
    let codex_deep_rail = TerminalLines::from_raw_lines(
        0,
        [
            "› Show table",
            "",
            "\x1b[1m\x1b[38;5;2m•\x1b[0m \x1b[1mRan\x1b[0m \x1b[38;2;137;180;250mcat\x1b[38;2;205;214;244m table.txt\x1b[39m",
            "    │ col A │ col B │",
        ],
    );
    let doc = read(AgentKind::Codex, &codex_deep_rail);
    assert_eq!(tool_calls(&doc.blocks), vec![("Ran", "cat table.txt")]);
    assert!(all_agent_text(&doc.blocks).contains("col A"));

    // 5. Claude: Start-screen notice text inside an agent reply or code fence is preserved.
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
fn differential_all_main_fixtures_identical_at_recorded_and_narrow_widths() {
    // Explicit exception list for fixtures already on main whose document at
    // recorded width changed because of a documented fix. Empty: every main
    // fixture produces the exact same ConversationDocument at recorded width.
    const DOCUMENTED_EXCEPTIONS: &[(&str, &str)] = &[];

    let manifest_path = fixtures_root().join("expected").join("manifest.json");
    let manifest_text = fs::read_to_string(&manifest_path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", manifest_path.display()));
    let entries: Vec<ManifestEntry> = serde_json::from_str(&manifest_text).expect("manifest.json must parse as JSON");
    assert!(entries.len() >= 107, "manifest must cover all main fixtures");

    let docs_dir = fixtures_root().join("documents");
    for entry in &entries {
        if DOCUMENTED_EXCEPTIONS.iter().any(|(name, _)| *name == entry.expected) {
            continue;
        }
        let recorded =
            load_recorded_lines_with_opts(&entry.file, entry.options.base_line_no, entry.options.view_state_cols);
        let kind = parse_agent_kind(&entry.agent_kind);
        let actual_doc = match kind {
            Some(k) => build(k, &recorded, None),
            None => build_from_raw(&RawDocument::no_conversation_form(), None),
        };
        let golden_path = docs_dir.join(&entry.expected);
        let golden_text = fs::read_to_string(&golden_path)
            .unwrap_or_else(|err| panic!("missing golden document {}: {err}", golden_path.display()));
        let golden_doc: ConversationDocument = serde_json::from_str(&golden_text)
            .unwrap_or_else(|err| panic!("invalid golden JSON {}: {err}", golden_path.display()));
        assert_eq!(
            actual_doc, golden_doc,
            "recorded-width differential regression in {}",
            entry.expected
        );

        let Some(agent_kind) = kind else {
            continue;
        };
        let baseline_model = extract_model_info(agent_kind, &recorded);
        for cols in WIDTHS {
            let wrapped = soft_wrap_recorded(&recorded, cols);
            let wrapped_doc = build(agent_kind, &wrapped, None);
            assert_eq!(
                wrapped_doc, actual_doc,
                "soft-wrapped differential regression in {} at cols={cols}",
                entry.expected
            );
            assert_eq!(
                extract_model_info(agent_kind, &wrapped),
                baseline_model,
                "soft-wrapped model info diverged in {} at cols={cols}",
                entry.expected
            );
        }
    }
}
