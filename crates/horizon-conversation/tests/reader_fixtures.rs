//! Fixture harness, safety/limit tests, and performance benchmark for the
//! terminal conversation reader.

mod common;

use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use horizon_conversation::AgentKind;
use horizon_conversation::reader::layout::{CODE_MARK, QUOTE_BAR, TABLE_RULE};
use horizon_conversation::reader::{
    CellAttributes, RawBlock, RawBlockContent, RawDocument, RawInlineRun, RawParagraph, RawQuestionForm,
    RawQuestionReview, RawQuestionState, ReaderLimits, TerminalCell, TerminalColor, TerminalLine, TerminalLines,
    parse_inline_markdown, read,
};
use serde::Deserialize;
use serde_json::{Value, json};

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

fn load_terminal_lines(file: &str, base_line: u64, view_state_cols: Option<usize>) -> TerminalLines {
    let path = fixtures_root().join("terminal").join(file);
    let raw_text =
        fs::read_to_string(&path).unwrap_or_else(|err| panic!("failed to read fixture {}: {err}", path.display()));
    let unescaped = raw_text.replace("\\x1b", "\x1b").replace("\\x20", " ");
    let raw_lines: Vec<&str> = unescaped.split('\n').collect();
    if let Some(cols) = view_state_cols {
        TerminalLines::from_raw_lines_cols(base_line, cols, raw_lines)
    } else {
        TerminalLines::from_raw_lines(base_line, raw_lines)
    }
}

fn serialize_run(run: &RawInlineRun) -> Value {
    json!({
        "text": run.text,
        "style": run.style.bits(),
        "linkURI": run.link_uri.as_deref(),
    })
}

fn serialize_paragraph(para: &RawParagraph, is_monospace: bool) -> Value {
    let is_prose = !is_monospace && !para.text.starts_with(CODE_MARK) && !para.text.starts_with('|');
    let rows = if is_prose {
        Value::Array(
            para.rows()
                .iter()
                .map(|row| {
                    json!({
                        "marker": row.marker,
                        "runs": row.runs.iter().map(serialize_run).collect::<Vec<_>>(),
                    })
                })
                .collect(),
        )
    } else {
        Value::Null
    };
    json!({
        "text": para.text,
        "rows": rows,
    })
}

fn serialize_review(review: &RawQuestionReview) -> Value {
    json!({
        "tabs": review.tabs,
        "answers": review.answers.iter().map(|ans| json!({
            "question": ans.question,
            "value": ans.value,
        })).collect::<Vec<_>>(),
    })
}

fn serialize_form(form: &RawQuestionForm) -> Value {
    let mut obj = json!({
        "tabs": form.tabs.iter().map(|tab| json!({
            "title": tab.title,
            "isAnswered": tab.is_answered,
        })).collect::<Vec<_>>(),
        "question": form.question,
        "options": form.options.iter().map(|opt| json!({
            "number": opt.number,
            "label": opt.label,
            "description": opt.description,
            "isChecked": opt.is_checked,
        })).collect::<Vec<_>>(),
        "otherOptionNumber": form.other_option_number,
        "submitOptionNumber": form.submit_option_number,
        "isMultiSelect": form.is_multi_select,
        "cursorNumber": form.cursor_number,
        "review": form.review.as_ref().map(serialize_review),
    });
    if let Some(active_tab) = form.active_tab
        && let Some(map) = obj.as_object_mut()
    {
        map.insert("activeTab".to_owned(), json!(active_tab));
    }
    obj
}

fn serialize_block(block: &RawBlock) -> Value {
    match &block.content {
        RawBlockContent::Person { paragraphs } => json!({
            "id": block.id,
            "kind": "person",
            "paragraphs": paragraphs.iter().map(|p| serialize_paragraph(p, false)).collect::<Vec<_>>(),
        }),
        RawBlockContent::Agent {
            paragraphs,
            is_monospace,
        } => json!({
            "id": block.id,
            "kind": "agent",
            "isMonospace": is_monospace,
            "paragraphs": paragraphs.iter().map(|p| serialize_paragraph(p, *is_monospace)).collect::<Vec<_>>(),
        }),
        RawBlockContent::Tool {
            name,
            argument,
            preview,
        } => json!({
            "id": block.id,
            "kind": "tool",
            "name": name,
            "argument": argument,
            "preview": preview,
        }),
        RawBlockContent::Result { plain_lines, raw_lines } => json!({
            "id": block.id,
            "kind": "result",
            "plainLines": plain_lines,
            "rawLines": raw_lines,
        }),
        RawBlockContent::Question(state) => match state {
            RawQuestionState::Queued {
                questions,
                seconds_left,
            } => json!({
                "id": block.id,
                "kind": "question",
                "questionState": "queued",
                "questions": questions,
                "secondsLeft": seconds_left,
            }),
            RawQuestionState::Parsed(form) => json!({
                "id": block.id,
                "kind": "question",
                "questionState": "parsed",
                "form": serialize_form(form),
            }),
            RawQuestionState::Fallback { raw_lines } => json!({
                "id": block.id,
                "kind": "question",
                "questionState": "fallback",
                "rawLines": raw_lines,
            }),
        },
        RawBlockContent::Divider(label) => json!({
            "id": block.id,
            "kind": "divider",
            "label": label,
        }),
        RawBlockContent::QuestionsWaiting(count) => json!({
            "id": block.id,
            "kind": "divider",
            "label": horizon_conversation::model::questions_waiting_label(*count),
        }),
    }
}

fn serialize_document(doc: &RawDocument) -> Value {
    let status = doc.status.as_ref().map(|st| {
        json!({
            "symbol": st.symbol,
            "text": st.text,
        })
    });
    json!({
        "hasConversationForm": doc.has_conversation_form,
        "status": status,
        "blocks": doc.blocks.iter().map(serialize_block).collect::<Vec<_>>(),
    })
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

#[test]
fn all_fixtures_match_expected_json() {
    let manifest_path = fixtures_root().join("expected").join("manifest.json");
    let manifest_text = fs::read_to_string(&manifest_path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", manifest_path.display()));
    let entries: Vec<ManifestEntry> = serde_json::from_str(&manifest_text).expect("manifest.json must be valid JSON");

    let update = std::env::var_os("UPDATE_READER_SNAPSHOTS").is_some();
    let mut passed = 0usize;
    let mut failures: Vec<String> = Vec::new();

    for entry in &entries {
        let input = load_terminal_lines(&entry.file, entry.options.base_line_no, entry.options.view_state_cols);
        let doc = match parse_agent_kind(&entry.agent_kind) {
            Some(kind) => read(kind, &input),
            None => RawDocument::no_conversation_form(),
        };
        let actual = serialize_document(&doc);

        let expected_path = fixtures_root().join("expected").join(&entry.expected);
        if update || (std::env::var_os("UPDATE_EXPECTED_FIXTURES").is_some() && !expected_path.exists()) {
            let mut pretty = serde_json::to_string_pretty(&actual).expect("serialize actual");
            pretty.push('\n');
            fs::write(&expected_path, pretty)
                .unwrap_or_else(|err| panic!("failed to write {}: {err}", expected_path.display()));
            passed += 1;
            continue;
        }
        let expected_text = fs::read_to_string(&expected_path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", expected_path.display()));
        let expected: Value = serde_json::from_str(&expected_text)
            .unwrap_or_else(|err| panic!("invalid JSON in {}: {err}", expected_path.display()));

        if actual == expected {
            passed += 1;
        } else {
            let actual_pretty = serde_json::to_string_pretty(&actual).expect("serialize actual");
            let expected_pretty = serde_json::to_string_pretty(&expected).expect("serialize expected");
            failures.push(format!(
                "mismatch for {} (kind={}, expected={}):\n--- expected ---\n{}\n--- actual ---\n{}",
                entry.file, entry.agent_kind, entry.expected, expected_pretty, actual_pretty
            ));
        }
    }

    eprintln!("reader_fixtures: passed={passed}, total={}", entries.len());
    assert!(
        failures.is_empty(),
        "{} fixture(s) failed:\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
    assert_eq!(passed, entries.len(), "every manifest fixture must pass");
}

#[test]
fn all_fixture_result_blocks_keep_plain_and_raw_in_sync() {
    let manifest_path = fixtures_root().join("expected").join("manifest.json");
    let manifest_text = fs::read_to_string(&manifest_path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", manifest_path.display()));
    let entries: Vec<ManifestEntry> = serde_json::from_str(&manifest_text).expect("manifest.json must be valid JSON");

    let mut checked_blocks = 0usize;
    let mut checked_lines = 0usize;
    for entry in &entries {
        let Some(kind) = parse_agent_kind(&entry.agent_kind) else {
            continue;
        };
        let input = load_terminal_lines(&entry.file, entry.options.base_line_no, entry.options.view_state_cols);
        let doc = read(kind, &input);
        for (block_idx, block) in doc.blocks.iter().enumerate() {
            if let RawBlockContent::Result { plain_lines, raw_lines } = &block.content {
                checked_blocks += 1;
                assert_eq!(
                    plain_lines.len(),
                    raw_lines.len(),
                    "fixture {} (kind={}) block {block_idx} plain/raw length mismatch",
                    entry.file,
                    entry.agent_kind,
                );
                for (line_idx, (plain, raw)) in plain_lines.iter().zip(raw_lines.iter()).enumerate() {
                    checked_lines += 1;
                    // `mark_code` in the shared layout pass inserts the zero-width `CODE_MARK`
                    // sentinel on syntax-highlighted lines; strip it before comparing visible text.
                    let plain_visible = plain.replace(CODE_MARK, "");
                    let stripped_raw = TerminalLine::from_raw(raw)
                        .text
                        .trim_end_matches([' ', '\t', '\r', '\u{00A0}'])
                        .to_owned();
                    assert_eq!(
                        stripped_raw, plain_visible,
                        "fixture {} (kind={}) block {block_idx} line {line_idx}: plain ({plain:?}) != stripped raw ({stripped_raw:?}; raw={raw:?})",
                        entry.file, entry.agent_kind,
                    );
                }
            }
        }
    }
    assert!(checked_blocks > 0, "expected at least one Result block across fixtures");
    assert!(checked_lines > 0, "expected at least one Result line across fixtures");
}

#[test]
fn reader_never_panics_on_fixture_prefixes_or_random_bytes() {
    let prefix_cases: &[(AgentKind, &str)] = &[
        (AgentKind::Claude, "c1-conversation.txt"),
        (AgentKind::Claude, "c20-claude-layout.txt"),
        (AgentKind::Claude, "q7-review.txt"),
        (AgentKind::Codex, "c18-codex.txt"),
        (AgentKind::Agy, "c18-agy.txt"),
        (AgentKind::Grok, "c18-grok.txt"),
        (AgentKind::OpenCode, "c18-opencode.txt"),
        (AgentKind::KiloCode, "c18-kilo.txt"),
        (AgentKind::Pi, "c18-pi-tool-dark.txt"),
    ];
    for &(kind, file) in prefix_cases {
        let path = fixtures_root().join("terminal").join(file);
        let raw_text = fs::read_to_string(&path).expect("fixture readable");
        let unescaped = raw_text.replace("\\x1b", "\x1b").replace("\\x20", " ");
        for (byte_idx, _) in unescaped.char_indices() {
            let prefix = &unescaped[..byte_idx];
            let lines = TerminalLines::from_raw_lines(0, prefix.split('\n'));
            let doc = read(kind, &lines);
            assert!(doc.blocks.len() <= ReaderLimits::MAX_BLOCKS);
        }
    }

    let all_kinds = [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::OpenCode,
        AgentKind::Agy,
        AgentKind::KiloCode,
        AgentKind::Pi,
        AgentKind::Grok,
    ];
    // Deterministic xorshift64 pseudo-random byte streams covering escapes, control bytes, and UTF-8.
    let mut state: u64 = 0x5EED_CAFE_1234_5678;
    for case in 0..64 {
        let mut bytes = Vec::with_capacity(512);
        for _ in 0..512 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let b = (state & 0xFF) as u8;
            // Inject occasional ESC, newlines, and box/marker bytes.
            let injected = match b {
                0..=15 => 0x1B,
                16..=31 => b'\n',
                _ => b,
            };
            bytes.push(injected);
        }
        let lossy = String::from_utf8_lossy(&bytes);
        let lines = TerminalLines::from_raw_lines(case, lossy.split('\n'));
        for &kind in &all_kinds {
            let doc = read(kind, &lines);
            assert!(doc.blocks.len() <= ReaderLimits::MAX_BLOCKS);
        }
    }
}

#[test]
fn reader_enforces_line_run_and_window_limits() {
    // Line byte limit and style run limit.
    let mut huge_sgr = String::new();
    for i in 0..3_000 {
        let _ = write!(huge_sgr, "\x1b[38;5;{}ma", i % 256);
    }
    let line = TerminalLine::from_raw(&huge_sgr);
    assert!(line.raw().len() <= ReaderLimits::MAX_LINE_BYTES);
    assert!(line.runs.len() <= ReaderLimits::MAX_RUNS_PER_LINE);

    // Oversized OSC 8 link is dropped.
    let huge_link = format!(
        "\x1b]8;;https://example.com/{}\x1b\\click\x1b]8;;\x1b\\",
        "a".repeat(3_000)
    );
    let link_line = TerminalLine::from_raw(&huge_link);
    assert!(link_line.runs.iter().all(|r| r.link_uri.is_none()));

    // Window limit: > 2,000 lines only parses the last 2,000 lines and preserves absolute IDs.
    let mut lines = vec!["❯ Earlier prompt".to_owned(), "● Earlier answer".to_owned()];
    lines.extend(std::iter::repeat_n("plain filler line".to_owned(), 2_100));
    lines.push("❯ Recent prompt".to_owned());
    lines.push("● Recent answer".to_owned());
    let input = TerminalLines::from_raw_lines(100, &lines);
    let doc = read(AgentKind::Claude, &input);
    assert!(doc.has_conversation_form);
    let person_block = doc
        .blocks
        .iter()
        .find(|b| matches!(b.content, RawBlockContent::Person { .. }))
        .expect("recent person block must be present");
    assert_eq!(person_block.id, 100 + 2_102);

    // Cell-backed input enforces line byte and link byte caps as well.
    let huge_cells = vec![
        TerminalCell {
            text: "x".repeat(ReaderLimits::MAX_LINE_BYTES * 2),
            fg: TerminalColor::DefaultForeground,
            bg: TerminalColor::DefaultBackground,
            attributes: CellAttributes::NONE,
            link_uri: Some(Arc::from(format!("https://example.com/{}", "z".repeat(3_000)))),
        };
        2
    ];
    let cell_line = TerminalLine::from_cells(&huge_cells);
    assert!(cell_line.text.len() <= ReaderLimits::MAX_LINE_BYTES);
    assert!(cell_line.raw().len() <= ReaderLimits::MAX_LINE_BYTES);
    assert!(cell_line.runs.iter().all(|r| r.link_uri.is_none()));
}

#[test]
fn reader_enforces_block_limit() {
    let total_lines = ReaderLimits::MAX_BLOCKS + 500;
    let mut lines = Vec::with_capacity(total_lines);
    for idx in 0..total_lines {
        if idx % 2 == 0 {
            lines.push(format!("❯ prompt {idx}"));
        } else {
            lines.push(format!("● answer {idx}"));
        }
    }
    let input = TerminalLines::from_raw_lines(10, &lines);
    let doc = read(AgentKind::Claude, &input);
    assert!(doc.has_conversation_form);
    assert!(doc.blocks.len() <= ReaderLimits::MAX_BLOCKS);
    assert_eq!(doc.blocks.len(), ReaderLimits::MAX_PARSED_LINES);
    let expected_first_id = 10 + (total_lines - ReaderLimits::MAX_PARSED_LINES) as u64;
    assert_eq!(doc.blocks[0].id, expected_first_id);
}

#[test]
fn reader_enforces_text_byte_limit() {
    let chunk = "x".repeat(15_000);
    let mut lines = vec!["❯ prompt".to_owned(), format!("● {chunk}")];
    for _ in 0..25 {
        lines.push(format!("  {chunk}"));
    }
    lines.push(format!("● Bash({chunk}"));
    for _ in 0..25 {
        lines.push(format!("  {chunk}"));
    }
    lines.push("  )".to_owned());
    lines.push(format!("✻ Working... {}", "s".repeat(2_000)));

    let input = TerminalLines::from_raw_lines(0, &lines);
    let doc = read(AgentKind::Claude, &input);
    assert!(doc.has_conversation_form);

    let agent_text_len = doc
        .blocks
        .iter()
        .find_map(|b| match &b.content {
            RawBlockContent::Agent { paragraphs, .. } => paragraphs.first().map(|p| p.text.len()),
            _ => None,
        })
        .expect("agent block must exist");
    assert_eq!(agent_text_len, ReaderLimits::MAX_TEXT_BYTES);

    let tool_arg_len = doc
        .blocks
        .iter()
        .find_map(|b| match &b.content {
            RawBlockContent::Tool { argument, .. } => Some(argument.len()),
            _ => None,
        })
        .expect("tool block must exist");
    assert!(tool_arg_len <= ReaderLimits::MAX_TEXT_BYTES);
    assert!(tool_arg_len >= ReaderLimits::MAX_TEXT_BYTES - 16);

    let status = doc.status.expect("status must exist");
    assert_eq!(status.text.len(), ReaderLimits::MAX_STATUS_BYTES);
}

#[test]
fn reader_enforces_table_column_limit() {
    let cols = 200usize;
    let mut top = String::from("  ┌");
    let mut header = String::from("  │");
    let mut mid = String::from("  ├");
    let mut row = String::from("  │");
    let mut bot = String::from("  └");
    for c in 0..cols {
        if c > 0 {
            top.push('┬');
            mid.push('┼');
            bot.push('┴');
        }
        top.push_str("───");
        mid.push_str("───");
        bot.push_str("───");
        let _ = write!(header, " h{c}│");
        let _ = write!(row, " v{c}│");
    }
    top.push('┐');
    mid.push('┤');
    bot.push('┘');

    let boxed_lines = vec![
        "❯ show table".to_owned(),
        "● Table:".to_owned(),
        top,
        header,
        mid,
        row,
        bot,
    ];
    let doc = read(AgentKind::Claude, &TerminalLines::from_raw_lines(0, &boxed_lines));
    let table_para = doc
        .blocks
        .iter()
        .find_map(|b| match &b.content {
            RawBlockContent::Agent { paragraphs, .. } => paragraphs.iter().find(|p| p.text.starts_with('|')),
            _ => None,
        })
        .expect("boxed table paragraph must exist");
    let data_lines: Vec<&str> = table_para.text.lines().filter(|&l| l != TABLE_RULE).collect();
    assert_eq!(data_lines.len(), 2);
    for line in data_lines {
        let cell_count = line.split('|').count().saturating_sub(2);
        assert_eq!(cell_count, ReaderLimits::MAX_TABLE_COLUMNS);
    }

    // Raw pipe-delimited table row without box-drawing characters is also cut.
    let mut raw_row = String::from("  |");
    for c in 0..cols {
        let _ = write!(raw_row, " c{c} |");
    }
    let raw_lines = vec!["❯ show pipe".to_owned(), "● Pipe:".to_owned(), raw_row];
    let raw_doc = read(AgentKind::Claude, &TerminalLines::from_raw_lines(0, &raw_lines));
    let raw_table_para = raw_doc
        .blocks
        .iter()
        .find_map(|b| match &b.content {
            RawBlockContent::Agent { paragraphs, .. } => paragraphs.iter().find(|p| p.text.starts_with('|')),
            _ => None,
        })
        .expect("raw pipe table paragraph must exist");
    let raw_cell_count = raw_table_para.text.split('|').count().saturating_sub(2);
    assert_eq!(raw_cell_count, ReaderLimits::MAX_TABLE_COLUMNS);
}

#[test]
fn reader_enforces_table_row_limit() {
    let total_rows = ReaderLimits::MAX_TABLE_ROWS + 200;
    let mut boxed_lines = Vec::with_capacity(total_rows + 6);
    boxed_lines.push("❯ big table".to_owned());
    boxed_lines.push("● Rows:".to_owned());
    boxed_lines.push("  ┌───┬───┐".to_owned());
    boxed_lines.push("  │ k │ v │".to_owned());
    boxed_lines.push("  ├───┼───┤".to_owned());
    for r in 0..total_rows {
        boxed_lines.push(format!("  │ {r} │ x │"));
    }
    boxed_lines.push("  └───┴───┘".to_owned());
    boxed_lines.push("● Done.".to_owned());

    let doc = read(AgentKind::Claude, &TerminalLines::from_raw_lines(0, &boxed_lines));
    let table_para = doc
        .blocks
        .iter()
        .find_map(|b| match &b.content {
            RawBlockContent::Agent { paragraphs, .. } => paragraphs.iter().find(|p| p.text.starts_with('|')),
            _ => None,
        })
        .expect("boxed table must exist");
    let data_rows = table_para.text.lines().filter(|&l| l != TABLE_RULE).count();
    assert_eq!(data_rows, ReaderLimits::MAX_TABLE_ROWS);

    // Raw pipe-delimited table rows are cut at the same limit.
    let mut pipe_lines = Vec::with_capacity(total_rows + 4);
    pipe_lines.push("❯ big pipe".to_owned());
    pipe_lines.push("● Pipe rows:".to_owned());
    for r in 0..total_rows {
        pipe_lines.push(format!("  | {r} | x |"));
    }
    pipe_lines.push("● Done.".to_owned());
    let pipe_doc = read(AgentKind::Claude, &TerminalLines::from_raw_lines(0, &pipe_lines));
    let pipe_para = pipe_doc
        .blocks
        .iter()
        .find_map(|b| match &b.content {
            RawBlockContent::Agent { paragraphs, .. } => paragraphs.iter().find(|p| p.text.starts_with('|')),
            _ => None,
        })
        .expect("raw pipe table must exist");
    let pipe_data_rows = pipe_para.text.lines().filter(|&l| l != TABLE_RULE).count();
    assert_eq!(pipe_data_rows, ReaderLimits::MAX_TABLE_ROWS);
}

#[test]
fn reader_enforces_nesting_depth_limit() {
    let deep_bars = format!("  {}deep quote", format!("{QUOTE_BAR} ").repeat(60));
    let deep_gt = format!("  {}deep markdown quote", "> ".repeat(60));
    let lines = vec![
        "❯ quote test".to_owned(),
        "● Intro".to_owned(),
        deep_bars,
        String::new(),
        deep_gt,
    ];
    let doc = read(AgentKind::Claude, &TerminalLines::from_raw_lines(0, &lines));
    let paragraphs = doc
        .blocks
        .iter()
        .find_map(|b| match &b.content {
            RawBlockContent::Agent { paragraphs, .. } => Some(paragraphs),
            _ => None,
        })
        .expect("agent paragraphs must exist");

    let bar_para = paragraphs
        .iter()
        .find(|p| p.text.contains("deep quote"))
        .expect("bar quote paragraph must exist");
    let bar_depth = bar_para.text.chars().filter(|&c| c == QUOTE_BAR).count();
    assert_eq!(bar_depth, ReaderLimits::MAX_NESTING_DEPTH);
    assert!(bar_para.text.ends_with("deep quote"));

    let gt_para = paragraphs
        .iter()
        .find(|p| p.text.contains("deep markdown quote"))
        .expect("gt quote paragraph must exist");
    let gt_depth = gt_para.text.chars().filter(|&c| c == '>').count();
    assert_eq!(gt_depth, ReaderLimits::MAX_NESTING_DEPTH);
    assert!(gt_para.text.ends_with("deep markdown quote"));
}

#[test]
fn reader_enforces_question_text_and_option_text_limits() {
    // Question text and option description exceeding MAX_TEXT_BYTES are cut.
    let q_chunk = "x".repeat(15_000);
    let d_chunk = "d".repeat(15_000);
    let mut lines = vec!["❯ ask".to_owned(), "● Asking".to_owned()];
    for _ in 0..20 {
        lines.push(format!("│ {q_chunk}"));
    }
    lines.push("❯ 1. Option A".to_owned());
    for _ in 0..20 {
        lines.push(format!("  {d_chunk}"));
    }
    lines.push("  2. Option B".to_owned());
    lines.push("  3. Type something.".to_owned());
    lines.push("Enter to select · ↑/↓ to navigate · Esc to cancel".to_owned());

    let doc = read(AgentKind::Claude, &TerminalLines::from_raw_lines(0, &lines));
    let form = doc
        .blocks
        .iter()
        .find_map(|b| match &b.content {
            RawBlockContent::Question(RawQuestionState::Parsed(f)) => Some(f),
            _ => None,
        })
        .expect("parsed question form must exist");
    assert_eq!(form.question.len(), ReaderLimits::MAX_TEXT_BYTES);
    assert_eq!(form.options[0].description.len(), ReaderLimits::MAX_TEXT_BYTES);

    // Review card summary, question, and answer values are also cut.
    let r_chunk = "r".repeat(15_000);
    let mut review_lines = vec![
        "← ☑ Topic ✔ Submit →".to_owned(),
        "Review your answers".to_owned(),
        format!(" ● {r_chunk}"),
    ];
    for _ in 0..20 {
        review_lines.push(format!("   {r_chunk}"));
    }
    review_lines.push(format!(" → {r_chunk}"));
    for _ in 0..20 {
        review_lines.push(format!("   {r_chunk}"));
    }
    review_lines.push("❯ 1. Submit answers".to_owned());
    review_lines.push("  2. Cancel".to_owned());

    let review_doc = read(AgentKind::Claude, &TerminalLines::from_raw_lines(0, &review_lines));
    let review_form = review_doc
        .blocks
        .iter()
        .find_map(|b| match &b.content {
            RawBlockContent::Question(RawQuestionState::Parsed(f)) => Some(f),
            _ => None,
        })
        .expect("parsed review form must exist");
    assert_eq!(review_form.options[0].description.len(), ReaderLimits::MAX_TEXT_BYTES);
    let review = review_form.review.as_ref().expect("review details must exist");
    assert_eq!(review.answers[0].question.len(), ReaderLimits::MAX_TEXT_BYTES);
    assert_eq!(review.answers[0].value.len(), ReaderLimits::MAX_TEXT_BYTES);
}

#[test]
fn reader_enforces_question_option_count_limit() {
    let mut tab_header = String::from("← ");
    for idx in 0..100 {
        let _ = write!(tab_header, "☐ T{idx} ");
    }
    tab_header.push('→');
    let lines = vec![
        "❯ multi-tab".to_owned(),
        "● Asking".to_owned(),
        tab_header,
        "│ Pick one?".to_owned(),
        "❯ 1. Alpha".to_owned(),
        "  2. Beta".to_owned(),
        "  3. Type something.".to_owned(),
        "Enter to select · ↑/↓ to navigate · Esc to cancel".to_owned(),
    ];
    let doc = read(AgentKind::Claude, &TerminalLines::from_raw_lines(0, &lines));
    let form = doc
        .blocks
        .iter()
        .find_map(|b| match &b.content {
            RawBlockContent::Question(RawQuestionState::Parsed(f)) => Some(f),
            _ => None,
        })
        .expect("parsed question with bounded tabs must exist");
    assert_eq!(form.tabs.len(), ReaderLimits::MAX_QUESTION_OPTIONS);

    // Oversized option list falls back and is bounded by MAX_RESULT_LINES (<= MAX_QUESTION_OPTIONS).
    let mut many_opts = vec!["❯ many".to_owned(), "● Asking".to_owned(), "│ Pick?".to_owned()];
    for num in 1..=100 {
        let prefix = if num == 95 { "❯ " } else { "  " };
        many_opts.push(format!("{prefix}{num}. Choice {num}"));
    }
    many_opts.push("Enter to select · ↑/↓ to navigate · Esc to cancel".to_owned());
    let fallback_doc = read(AgentKind::Claude, &TerminalLines::from_raw_lines(0, &many_opts));
    let question_state = fallback_doc
        .blocks
        .iter()
        .find_map(|b| match &b.content {
            RawBlockContent::Question(state) => Some(state),
            _ => None,
        })
        .expect("question block must exist");
    match question_state {
        RawQuestionState::Queued { .. } => panic!("a blocking prompt cannot be a waiting group"),
        RawQuestionState::Parsed(f) => assert!(f.options.len() <= ReaderLimits::MAX_QUESTION_OPTIONS),
        RawQuestionState::Fallback { raw_lines } => assert!(raw_lines.len() <= ReaderLimits::MAX_QUESTION_OPTIONS),
    }
}

#[test]
fn reader_enforces_preview_line_limit() {
    let mut lines = vec![
        "❯ run command".to_owned(),
        "● Bash(ls -la)".to_owned(),
        "  ⎿  line 0".to_owned(),
    ];
    for idx in 1..150 {
        lines.push(format!("     line {idx}"));
    }
    let doc = read(AgentKind::Claude, &TerminalLines::from_raw_lines(0, &lines));
    let (plain_lines, raw_lines) = doc
        .blocks
        .iter()
        .find_map(|b| match &b.content {
            RawBlockContent::Result { plain_lines, raw_lines } => Some((plain_lines, raw_lines)),
            _ => None,
        })
        .expect("result block must exist");
    assert_eq!(plain_lines.len(), ReaderLimits::MAX_RESULT_LINES);
    assert_eq!(raw_lines.len(), ReaderLimits::MAX_RESULT_LINES);
}

#[test]
fn reader_enforces_inline_run_and_paragraph_row_limits() {
    let many_codes = "`a` ".repeat(2_000);
    let runs = parse_inline_markdown(&many_codes);
    assert_eq!(runs.len(), ReaderLimits::MAX_INLINES_PER_SPAN);

    let many_rows = (0..1_500).map(|i| format!("- item {i}")).collect::<Vec<_>>().join("\n");
    let para = RawParagraph::plain(many_rows);
    let rows = para.rows();
    assert_eq!(rows.len(), ReaderLimits::MAX_PARAGRAPHS_PER_BLOCK);
}

#[test]
fn blocks_above_changed_line_keep_stable_id_and_content() {
    let base_lines = vec![
        "❯ First question",
        "● First answer paragraph.",
        "",
        "❯ Second question",
        "● Second answer streaming",
    ];
    let mut updated_lines = base_lines.clone();
    updated_lines[4] = "● Second answer streaming with more text.";
    updated_lines.push("  Continued on next line.");

    let first_doc = read(AgentKind::Claude, &TerminalLines::from_raw_lines(50, base_lines));
    let second_doc = read(AgentKind::Claude, &TerminalLines::from_raw_lines(50, updated_lines));

    assert!(first_doc.has_conversation_form);
    assert!(second_doc.has_conversation_form);
    assert_eq!(first_doc.blocks.len(), 4);
    assert_eq!(second_doc.blocks.len(), 4);
    assert_eq!(first_doc.blocks[0], second_doc.blocks[0]);
    assert_eq!(first_doc.blocks[1], second_doc.blocks[1]);
    assert_eq!(first_doc.blocks[2], second_doc.blocks[2]);
    assert_eq!(first_doc.blocks[0].id, 50);
    assert_eq!(first_doc.blocks[1].id, 51);
    assert_eq!(first_doc.blocks[2].id, 53);
    assert_eq!(first_doc.blocks[3].id, 54);
    assert_ne!(first_doc.blocks[3], second_doc.blocks[3]);
}

fn run_2000_line_timing(label: &str, kind: AgentKind, fixture: &str) {
    let sample = load_terminal_lines(fixture, 0, None);
    let mut repeated = Vec::with_capacity(ReaderLimits::MAX_PARSED_LINES);
    while repeated.len() < ReaderLimits::MAX_PARSED_LINES {
        for line in &sample.lines {
            if repeated.len() == ReaderLimits::MAX_PARSED_LINES {
                break;
            }
            repeated.push(line.clone());
        }
    }
    let input = TerminalLines {
        base_line: 0,
        lines: repeated,
    };

    // Warm-up pass, then measure.
    let warmup = read(kind, &input);
    assert!(warmup.has_conversation_form);

    let (elapsed, doc) = common::best_of(common::TIMING_SAMPLES, || read(kind, &input));

    assert!(doc.has_conversation_form);
    assert!(!doc.blocks.is_empty());
    eprintln!(
        "reader 2000-line {label} pass (best of {}): {:.2} ms ({} blocks)",
        common::TIMING_SAMPLES,
        elapsed.as_secs_f64() * 1000.0,
        doc.blocks.len()
    );
    let (profile, budget_ms) = if cfg!(debug_assertions) {
        ("test-profile", 100u128)
    } else {
        ("release", 5u128)
    };
    assert!(
        elapsed.as_millis() < budget_ms,
        "2000-line {label} reader pass took {elapsed:?}, exceeding {budget_ms} ms {profile} budget",
    );
}

fn measure_equal_work_reader_pass(
    kind: AgentKind,
    small_raw: &[String],
    scale: usize,
    full_raw: &[String],
) -> (std::time::Duration, std::time::Duration, TerminalLines, RawDocument) {
    // Warm up both sizes, then interleave equal-work windows (`scale` runs of `small_raw` vs
    // one run of `full_raw`, same total line count) so OS scheduler preemption affects both
    // sides symmetrically.
    let _ = read(kind, &TerminalLines::from_raw_lines(0, small_raw));
    let _ = read(kind, &TerminalLines::from_raw_lines(0, full_raw));

    let mut small_batch_best = std::time::Duration::MAX;
    let mut full_best = std::time::Duration::MAX;
    let mut last_result = None;
    for _ in 0..3 {
        let s_start = std::time::Instant::now();
        for _ in 0..scale {
            let s_input = TerminalLines::from_raw_lines(0, small_raw);
            let _ = read(kind, &s_input);
        }
        small_batch_best = small_batch_best.min(s_start.elapsed());

        let f_start = std::time::Instant::now();
        let input = TerminalLines::from_raw_lines(0, full_raw);
        let doc = read(kind, &input);
        full_best = full_best.min(f_start.elapsed());
        last_result = Some((input, doc));
    }
    let (input, doc) = last_result.expect("at least one sample");
    (small_batch_best, full_best, input, doc)
}

fn assert_2000_lines_max_osc8_bounded(
    label: &str,
    kind: AgentKind,
    first_line: &str,
    line_prefix: &str,
    trailing_marker: Option<&str>,
) {
    let prefix = "https://example.com/";
    let target = format!("{prefix}{}", "a".repeat(ReaderLimits::MAX_LINK_BYTES - prefix.len()));
    assert_eq!(target.len(), ReaderLimits::MAX_LINK_BYTES);

    let open = format!("{line_prefix}\x1b]8;;{target}\x1b\\");
    let close = "\x1b]8;;\x1b\\";
    let body_len = ReaderLimits::MAX_LINE_BYTES - open.len() - close.len() - 1;
    let linked_line = format!("{open}{}{close}", "x".repeat(body_len));
    assert!(linked_line.len() < ReaderLimits::MAX_LINE_BYTES);

    let build_raw_lines = |total_lines: usize| {
        let body_count = total_lines - 1 - usize::from(trailing_marker.is_some());
        let mut lines = Vec::with_capacity(total_lines);
        lines.push(first_line.to_owned());
        for _ in 0..body_count {
            lines.push(linked_line.clone());
        }
        if let Some(marker) = trailing_marker {
            lines.push(marker.to_owned());
        }
        lines
    };

    let scale = 16usize;
    let small_lines = ReaderLimits::MAX_PARSED_LINES / scale;
    let small_raw = build_raw_lines(small_lines);
    let raw_lines = build_raw_lines(ReaderLimits::MAX_PARSED_LINES);
    let (small_batch_best, elapsed, input, doc) = measure_equal_work_reader_pass(kind, &small_raw, scale, &raw_lines);

    assert!(doc.has_conversation_form, "{label} must detect conversation form");
    assert!(doc.blocks.len() <= ReaderLimits::MAX_BLOCKS);

    let mut unique_input_targets: HashSet<(usize, usize)> = HashSet::new();
    for line in &input.lines {
        assert!(line.runs.len() <= ReaderLimits::MAX_RUNS_PER_LINE);
        for run in &line.runs {
            if let Some(uri) = &run.link_uri {
                unique_input_targets.insert((Arc::as_ptr(uri).cast::<()>() as usize, uri.len()));
            }
        }
    }
    let stored_input_link_bytes: usize = unique_input_targets.iter().map(|&(_, len)| len).sum();
    let max_allowed_link_bytes = input.lines.len() * ReaderLimits::MAX_LINK_BYTES;
    assert!(
        stored_input_link_bytes <= max_allowed_link_bytes,
        "{label}: stored input link bytes {stored_input_link_bytes} exceeded lines * target_size ({max_allowed_link_bytes})",
    );

    let mut unique_doc_targets: HashSet<(usize, usize)> = HashSet::new();
    for block in &doc.blocks {
        if let RawBlockContent::Agent { paragraphs, .. } = &block.content {
            for para in paragraphs {
                for row in para.rows() {
                    for run in row.runs {
                        if let Some(uri) = &run.link_uri {
                            let key = (Arc::as_ptr(uri).cast::<()>() as usize, uri.len());
                            assert!(
                                unique_input_targets.contains(&key),
                                "{label}: document link target must share input Arc<str> without copying",
                            );
                            unique_doc_targets.insert(key);
                        }
                    }
                }
            }
        }
    }
    let stored_doc_link_bytes: usize = unique_doc_targets.iter().map(|&(_, len)| len).sum();
    assert!(stored_doc_link_bytes > 0, "{label}: expected linked runs in document");
    assert!(stored_doc_link_bytes <= max_allowed_link_bytes);

    eprintln!(
        "reader 2000-line {label} max-OSC8 pass (best of 3): {scale}x{small_lines}={:.2} ms, 1x{}={:.2} ms (stored link bytes: {} B <= {} B)",
        small_batch_best.as_secs_f64() * 1000.0,
        ReaderLimits::MAX_PARSED_LINES,
        elapsed.as_secs_f64() * 1000.0,
        stored_input_link_bytes,
        max_allowed_link_bytes,
    );
    // Equal total lines: 16 x 125 vs 1 x 2000. O(n) gives ~1x; O(n^2) gives ~16x.
    // Checking the equal-work ratio avoids runner-speed and preemption flakes while still
    // catching quadratic blow-ups, paired with a generous absolute safety ceiling.
    let small_batch_ns = small_batch_best.as_nanos().max(1);
    let full_ns = elapsed.as_nanos();
    assert!(
        full_ns < small_batch_ns * 6,
        "2000-line {label} max-OSC8 pass scaled super-linearly: {scale}x{small_lines}={small_batch_best:?}, 1x{}={elapsed:?}",
        ReaderLimits::MAX_PARSED_LINES,
    );
    let (profile, budget_ms) = if cfg!(debug_assertions) {
        ("test-profile", 10_000u128)
    } else {
        ("release", 2_000u128)
    };
    assert!(
        elapsed.as_millis() < budget_ms,
        "2000-line {label} max-OSC8 pass took {elapsed:?}, exceeding {budget_ms} ms {profile} ceiling",
    );
}

#[test]
fn reader_2000_lines_max_osc8_link_stays_bounded_in_time_and_memory() {
    assert_2000_lines_max_osc8_bounded("claude", AgentKind::Claude, "❯ link stress", "● ", None);
    assert_2000_lines_max_osc8_bounded("line-format", AgentKind::Codex, "› link stress", "• ", None);
    assert_2000_lines_max_osc8_bounded(
        "boxed",
        AgentKind::OpenCode,
        "  ┃  link stress",
        "     ",
        Some("     ▣ Build · done"),
    );
}

fn assert_2000_lines_distinct_sgr_bounded(
    label: &str,
    kind: AgentKind,
    first_line: &str,
    cell_prefix: &[&str],
    raw_prefix: &str,
    trailing_marker: Option<&str>,
) {
    // 1. Cell-backed input: 2,000 lines of 4,096 styled cells each with a distinct SGR color.
    let mut template_cells = Vec::with_capacity(ReaderLimits::MAX_CELLS_PER_LINE);
    for &glyph in cell_prefix {
        template_cells.push(TerminalCell {
            text: glyph.to_owned(),
            fg: TerminalColor::DefaultForeground,
            bg: TerminalColor::DefaultBackground,
            attributes: CellAttributes::NONE,
            link_uri: None,
        });
    }
    for c in cell_prefix.len()..ReaderLimits::MAX_CELLS_PER_LINE {
        let r = c.to_le_bytes()[0];
        let g = (c >> 8).to_le_bytes()[0];
        let b = (c * 7).to_le_bytes()[0];
        template_cells.push(TerminalCell {
            text: "x".to_owned(),
            fg: TerminalColor::Rgb(r, g, b),
            bg: TerminalColor::DefaultBackground,
            attributes: CellAttributes::NONE,
            link_uri: None,
        });
    }
    let styled_cell_line = TerminalLine::from_cells(&template_cells);
    assert_eq!(styled_cell_line.runs.len(), ReaderLimits::MAX_RUNS_PER_LINE);
    assert!(styled_cell_line.raw().len() <= ReaderLimits::MAX_LINE_BYTES);

    let body_count = ReaderLimits::MAX_PARSED_LINES - 1 - usize::from(trailing_marker.is_some());
    let mut cell_lines = Vec::with_capacity(ReaderLimits::MAX_PARSED_LINES);
    cell_lines.push(TerminalLine::from_raw(first_line));
    for _ in 0..body_count {
        cell_lines.push(styled_cell_line.clone());
    }
    if let Some(marker) = trailing_marker {
        cell_lines.push(TerminalLine::from_raw(marker));
    }
    let cell_input = TerminalLines {
        base_line: 0,
        lines: cell_lines,
    };

    let (elapsed_cells, cell_doc) = common::best_of(common::TIMING_SAMPLES, || read(kind, &cell_input));
    assert!(cell_doc.has_conversation_form, "{label} cell input must parse");
    assert!(cell_doc.blocks.len() <= ReaderLimits::MAX_BLOCKS);
    for block in &cell_doc.blocks {
        if let RawBlockContent::Agent { paragraphs, .. } = &block.content {
            for para in paragraphs {
                for row in para.rows() {
                    assert!(row.runs.len() <= ReaderLimits::MAX_INLINES_PER_SPAN);
                }
            }
        }
    }

    // 2. Raw ANSI input: 2,000 lines just under MAX_LINE_BYTES packed with distinct SGR colors per cell.
    let mut raw_styled = String::from(raw_prefix);
    for c in 0..ReaderLimits::MAX_CELLS_PER_LINE {
        let next = format!("\x1b[38;5;{}mx", c % 256);
        if raw_styled.len() + next.len() >= ReaderLimits::MAX_LINE_BYTES {
            break;
        }
        raw_styled.push_str(&next);
    }
    assert!(raw_styled.len() < ReaderLimits::MAX_LINE_BYTES);
    let mut raw_lines = Vec::with_capacity(ReaderLimits::MAX_PARSED_LINES);
    raw_lines.push(first_line.to_owned());
    for _ in 0..body_count {
        raw_lines.push(raw_styled.clone());
    }
    if let Some(marker) = trailing_marker {
        raw_lines.push(marker.to_owned());
    }

    let (elapsed_raw_parse, raw_input) =
        common::best_of(common::TIMING_SAMPLES, || TerminalLines::from_raw_lines(0, &raw_lines));

    let (elapsed_raw_read, raw_doc) = common::best_of(common::TIMING_SAMPLES, || read(kind, &raw_input));

    assert!(raw_doc.has_conversation_form, "{label} raw input must parse");
    assert!(raw_doc.blocks.len() <= ReaderLimits::MAX_BLOCKS);
    for line in &raw_input.lines {
        assert!(line.runs.len() <= ReaderLimits::MAX_RUNS_PER_LINE);
    }

    eprintln!(
        "reader 2000-line {label} distinct-SGR pass (best of {}): cells_read={:.2} ms, raw_parse={:.2} ms, raw_read={:.2} ms",
        common::TIMING_SAMPLES,
        elapsed_cells.as_secs_f64() * 1000.0,
        elapsed_raw_parse.as_secs_f64() * 1000.0,
        elapsed_raw_read.as_secs_f64() * 1000.0,
    );
    let (profile, cells_budget_ms, raw_read_budget_ms, raw_parse_budget_ms) = if cfg!(debug_assertions) {
        ("test-profile", 2_000u128, 1_500u128, 3_000u128)
    } else {
        ("release", 250u128, 250u128, 500u128)
    };
    assert!(
        elapsed_cells.as_millis() < cells_budget_ms,
        "2000-line {label} 4096-cell distinct-SGR pass took {elapsed_cells:?}, exceeding {cells_budget_ms} ms {profile} budget",
    );
    assert!(
        elapsed_raw_read.as_millis() < raw_read_budget_ms,
        "2000-line {label} raw distinct-SGR read pass took {elapsed_raw_read:?}, exceeding {raw_read_budget_ms} ms {profile} budget",
    );
    assert!(
        elapsed_raw_parse.as_millis() < raw_parse_budget_ms,
        "2000-line {label} raw distinct-SGR parse took {elapsed_raw_parse:?}, exceeding {raw_parse_budget_ms} ms {profile} budget",
    );
}

#[test]
fn reader_2000_lines_4096_distinct_sgr_cells_stays_bounded_in_time_and_memory() {
    assert_2000_lines_distinct_sgr_bounded("claude", AgentKind::Claude, "❯ color stress", &["●", " "], "● ", None);
    assert_2000_lines_distinct_sgr_bounded(
        "line-format",
        AgentKind::Codex,
        "› color stress",
        &["•", " "],
        "• ",
        None,
    );
    assert_2000_lines_distinct_sgr_bounded(
        "boxed",
        AgentKind::OpenCode,
        "  ┃  color stress",
        &[" ", " ", " ", " ", " "],
        "     ",
        Some("     ▣ Build · done"),
    );
}

#[test]
fn reader_2000_line_family_passes_meet_timing_budget() {
    run_2000_line_timing("claude", AgentKind::Claude, "c1-conversation.txt");
    run_2000_line_timing("line-format (codex)", AgentKind::Codex, "c18-codex.txt");
    run_2000_line_timing("boxed (opencode)", AgentKind::OpenCode, "c18-opencode.txt");
    run_2000_line_timing("boxed (pi)", AgentKind::Pi, "c18-pi-tool-dark.txt");
}

#[test]
fn line_format_enforces_block_and_window_limits() {
    let total_lines = ReaderLimits::MAX_BLOCKS + 500;
    let mut lines = Vec::with_capacity(total_lines);
    for idx in 0..total_lines {
        if idx % 2 == 0 {
            lines.push(format!("› prompt {idx}"));
        } else {
            lines.push(format!("• answer {idx}"));
        }
    }
    let doc = read(AgentKind::Codex, &TerminalLines::from_raw_lines(10, &lines));
    assert!(doc.has_conversation_form);
    assert!(doc.blocks.len() <= ReaderLimits::MAX_BLOCKS);
    assert_eq!(doc.blocks.len(), ReaderLimits::MAX_PARSED_LINES);
    let expected_first_id = 10 + (total_lines - ReaderLimits::MAX_PARSED_LINES) as u64;
    assert_eq!(doc.blocks[0].id, expected_first_id);
}

#[test]
fn boxed_enforces_block_and_window_limits() {
    let total_lines = ReaderLimits::MAX_BLOCKS + 500;
    let mut lines = Vec::with_capacity(total_lines);
    for idx in 0..total_lines {
        if idx % 2 == 0 {
            lines.push(format!("  ┃  prompt {idx}"));
        } else {
            lines.push(format!("     answer {idx}"));
        }
    }
    let doc = read(AgentKind::OpenCode, &TerminalLines::from_raw_lines(20, &lines));
    assert!(doc.has_conversation_form);
    assert!(doc.blocks.len() <= ReaderLimits::MAX_BLOCKS);
    assert_eq!(doc.blocks.len(), ReaderLimits::MAX_PARSED_LINES);
    let expected_first_id = 20 + (total_lines - ReaderLimits::MAX_PARSED_LINES) as u64;
    assert_eq!(doc.blocks[0].id, expected_first_id);
}

#[test]
fn line_format_enforces_text_byte_and_status_limits() {
    let chunk = "x".repeat(15_000);
    let mut lines = vec!["› prompt".to_owned(), format!("• {chunk}")];
    for _ in 0..25 {
        lines.push(format!("  {chunk}"));
    }
    lines.push(format!("• Bash({chunk}"));
    for _ in 0..25 {
        lines.push(format!("  {chunk}"));
    }
    lines.push("  )".to_owned());
    lines.push(format!("• Working (esc to interrupt) {}", "s".repeat(2_000)));

    let doc = read(AgentKind::Codex, &TerminalLines::from_raw_lines(0, &lines));
    assert!(doc.has_conversation_form);
    let agent_len = doc
        .blocks
        .iter()
        .find_map(|b| match &b.content {
            RawBlockContent::Agent { paragraphs, .. } => paragraphs.first().map(|p| p.text.len()),
            _ => None,
        })
        .expect("agent block must exist");
    assert_eq!(agent_len, ReaderLimits::MAX_TEXT_BYTES);

    let tool_arg_len = doc
        .blocks
        .iter()
        .find_map(|b| match &b.content {
            RawBlockContent::Tool { argument, .. } => Some(argument.len()),
            _ => None,
        })
        .expect("tool block must exist");
    assert!(tool_arg_len <= ReaderLimits::MAX_TEXT_BYTES);
    assert!(tool_arg_len >= ReaderLimits::MAX_TEXT_BYTES - 16);

    let status = doc.status.expect("status must exist");
    assert_eq!(status.text.len(), ReaderLimits::MAX_STATUS_BYTES);
}

#[test]
fn boxed_enforces_text_byte_and_status_limits() {
    let chunk = "x".repeat(15_000);
    let mut lines = vec!["  ┃  prompt".to_owned(), String::new()];
    for _ in 0..25 {
        lines.push(format!("     {chunk}"));
    }
    lines.push(String::new());
    lines.push(format!("  ┃  $ {chunk}"));
    lines.push(format!("  ┃  {chunk}"));
    lines.push(String::new());
    lines.push(format!("⠋ Working... {}", "s".repeat(2_000)));

    let doc = read(AgentKind::OpenCode, &TerminalLines::from_raw_lines(0, &lines));
    assert!(doc.has_conversation_form);
    let agent_len = doc
        .blocks
        .iter()
        .find_map(|b| match &b.content {
            RawBlockContent::Agent { paragraphs, .. } => paragraphs.first().map(|p| p.text.len()),
            _ => None,
        })
        .expect("agent block must exist");
    assert_eq!(agent_len, ReaderLimits::MAX_TEXT_BYTES);

    let tool_arg_len = doc
        .blocks
        .iter()
        .find_map(|b| match &b.content {
            RawBlockContent::Tool { argument, .. } => Some(argument.len()),
            _ => None,
        })
        .expect("tool block must exist");
    assert!(tool_arg_len <= ReaderLimits::MAX_TEXT_BYTES);

    let status = doc.status.expect("status must exist");
    assert_eq!(status.text.len(), ReaderLimits::MAX_STATUS_BYTES);
}

#[test]
fn line_format_and_boxed_enforce_table_column_and_row_limits() {
    let cols = 200usize;
    let mut raw_row = String::from("  |");
    for c in 0..cols {
        let _ = write!(raw_row, " c{c} |");
    }
    let total_rows = ReaderLimits::MAX_TABLE_ROWS + 100;

    for (kind, person, agent_prefix, trailing) in [
        (AgentKind::Codex, "› show table", "• ", "• Done."),
        (AgentKind::OpenCode, "  ┃  show table", "     ", "     ▣ Build · done"),
    ] {
        let col_lines = vec![
            person.to_owned(),
            format!("{agent_prefix}Pipe:"),
            raw_row.clone(),
            trailing.to_owned(),
        ];
        let col_doc = read(kind, &TerminalLines::from_raw_lines(0, &col_lines));
        let col_para = col_doc
            .blocks
            .iter()
            .find_map(|b| match &b.content {
                RawBlockContent::Agent { paragraphs, .. } => paragraphs.iter().find(|p| p.text.starts_with('|')),
                _ => None,
            })
            .expect("pipe table paragraph must exist");
        let cell_count = col_para.text.split('|').count().saturating_sub(2);
        assert_eq!(cell_count, ReaderLimits::MAX_TABLE_COLUMNS);

        let mut row_lines = Vec::with_capacity(total_rows + 4);
        row_lines.push(person.to_owned());
        row_lines.push(format!("{agent_prefix}Rows:"));
        for r in 0..total_rows {
            row_lines.push(format!("  | {r} | x |"));
        }
        row_lines.push(trailing.to_owned());
        let row_doc = read(kind, &TerminalLines::from_raw_lines(0, &row_lines));
        let row_para = row_doc
            .blocks
            .iter()
            .find_map(|b| match &b.content {
                RawBlockContent::Agent { paragraphs, .. } => paragraphs.iter().find(|p| p.text.starts_with('|')),
                _ => None,
            })
            .expect("pipe table rows must exist");
        let data_rows = row_para.text.lines().filter(|&l| l != TABLE_RULE).count();
        assert_eq!(data_rows, ReaderLimits::MAX_TABLE_ROWS);
    }
}

#[test]
fn line_format_and_boxed_enforce_nesting_depth_limit() {
    let deep_bars = format!("  {}deep quote", format!("{QUOTE_BAR} ").repeat(60));
    let deep_gt = format!("  {}deep markdown quote", "> ".repeat(60));

    for (kind, person, intro) in [
        (AgentKind::Codex, "› quote test", "• Intro"),
        (AgentKind::OpenCode, "  ┃  quote test", "     Intro"),
    ] {
        let lines = vec![
            person.to_owned(),
            intro.to_owned(),
            deep_bars.clone(),
            String::new(),
            deep_gt.clone(),
        ];
        let doc = read(kind, &TerminalLines::from_raw_lines(0, &lines));
        let paragraphs = doc
            .blocks
            .iter()
            .find_map(|b| match &b.content {
                RawBlockContent::Agent { paragraphs, .. } => Some(paragraphs),
                _ => None,
            })
            .expect("agent paragraphs must exist");

        let bar_para = paragraphs
            .iter()
            .find(|p| p.text.contains("deep quote"))
            .expect("bar quote paragraph must exist");
        let bar_depth = bar_para.text.chars().filter(|&c| c == QUOTE_BAR).count();
        assert_eq!(bar_depth, ReaderLimits::MAX_NESTING_DEPTH);
        assert!(bar_para.text.ends_with("deep quote"));

        let gt_para = paragraphs
            .iter()
            .find(|p| p.text.contains("deep markdown quote"))
            .expect("gt quote paragraph must exist");
        let gt_depth = gt_para.text.chars().filter(|&c| c == '>').count();
        assert!(gt_depth <= ReaderLimits::MAX_NESTING_DEPTH);
        assert!(gt_para.text.ends_with("deep markdown quote"));
    }
}

#[test]
fn line_format_and_boxed_enforce_preview_line_limit() {
    let mut codex_lines = vec![
        "› run command".to_owned(),
        "• Ran ls -la".to_owned(),
        "  └ line 0".to_owned(),
    ];
    for idx in 1..150 {
        codex_lines.push(format!("    line {idx}"));
    }
    let codex_doc = read(AgentKind::Codex, &TerminalLines::from_raw_lines(0, &codex_lines));
    let (codex_plain, codex_raw) = codex_doc
        .blocks
        .iter()
        .find_map(|b| match &b.content {
            RawBlockContent::Result { plain_lines, raw_lines } => Some((plain_lines, raw_lines)),
            _ => None,
        })
        .expect("codex result block must exist");
    assert_eq!(codex_plain.len(), ReaderLimits::MAX_RESULT_LINES);
    assert_eq!(codex_raw.len(), ReaderLimits::MAX_RESULT_LINES);

    let mut opencode_lines = vec!["  ┃  run command".to_owned(), String::new(), "  ┃  $ ls -la".to_owned()];
    for idx in 0..150 {
        opencode_lines.push(format!("  ┃  line {idx}"));
    }
    let opencode_doc = read(AgentKind::OpenCode, &TerminalLines::from_raw_lines(0, &opencode_lines));
    let (oc_plain, oc_raw) = opencode_doc
        .blocks
        .iter()
        .find_map(|b| match &b.content {
            RawBlockContent::Result { plain_lines, raw_lines } => Some((plain_lines, raw_lines)),
            _ => None,
        })
        .expect("opencode result block must exist");
    assert_eq!(oc_plain.len(), ReaderLimits::MAX_RESULT_LINES);
    assert_eq!(oc_raw.len(), ReaderLimits::MAX_RESULT_LINES);
}

#[test]
fn line_format_and_boxed_enforce_inline_run_and_paragraph_row_limits() {
    let many_codes = "`a` ".repeat(2_000);
    for (kind, person, agent_line) in [
        (AgentKind::Codex, "› runs", format!("• {many_codes}")),
        (AgentKind::OpenCode, "  ┃  runs", format!("     {many_codes}")),
    ] {
        let doc = read(
            kind,
            &TerminalLines::from_raw_lines(0, &[person.to_owned(), agent_line]),
        );
        let para = doc
            .blocks
            .iter()
            .find_map(|b| match &b.content {
                RawBlockContent::Agent { paragraphs, .. } => paragraphs.first(),
                _ => None,
            })
            .expect("agent paragraph must exist");
        for row in para.rows() {
            assert!(row.runs.len() <= ReaderLimits::MAX_INLINES_PER_SPAN);
        }
    }
}
