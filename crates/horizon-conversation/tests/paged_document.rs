//! Property, boundary, window-eviction, fixture-replay, fuzz, and join-scaling
//! tests for `horizon_conversation::document::paged`.

use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use horizon_conversation::document::build;
use horizon_conversation::reader::{ReaderLimits, TerminalLine, TerminalLines};
use horizon_conversation::{
    AgentKind, Block, CONVERSATION_HISTORY_PAGE_LINES, LineRange, MAX_HISTORY_PAGE_LINES, MAX_LOADED_HISTORY_PAGES,
    PageWindowEntry, PagedDocument, ReparseReason, build_paged_document, build_paged_history, check_page_join,
    evict_blocks_before, first_turn_boundary_line, parse_older_history_page, parse_tail_history_page,
    select_pages_to_release,
};
use proptest::prelude::*;
use serde::Deserialize;

#[derive(Deserialize)]
struct ManifestEntry {
    file: String,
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

fn load_terminal_lines(file: &str, base_line: u64, view_state_cols: Option<usize>) -> TerminalLines {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("terminal")
        .join(file);
    let raw = fs::read_to_string(&path).unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    let unescaped = raw.replace("\\x1b", "\x1b").replace("\\x20", " ");
    let raw_lines: Vec<&str> = unescaped.split('\n').collect();
    if let Some(cols) = view_state_cols {
        TerminalLines::from_raw_lines_cols(base_line, cols, raw_lines)
    } else {
        TerminalLines::from_raw_lines(base_line, raw_lines)
    }
}

fn assert_strictly_ascending_unique_ids(blocks: &[Block], context: &str) {
    for pair in blocks.windows(2) {
        assert!(
            pair[0].id < pair[1].id,
            "{context}: BlockIds must be unique and strictly ascending, saw {:?} then {:?}",
            pair[0].id,
            pair[1].id
        );
    }
}

fn assert_matches_one_shot(label: &str, kind: AgentKind, full: &TerminalLines, page_size: usize) {
    let one_shot = build(kind, full, None);
    let paged_doc = build_paged_document(kind, full, page_size);
    let paged = paged_doc.to_document();

    assert_strictly_ascending_unique_ids(&paged.blocks, label);
    assert_eq!(
        paged.blocks, one_shot.blocks,
        "{label} (page_size={page_size}): blocks diverged from one-shot"
    );
    assert_eq!(
        paged.has_conversation_form, one_shot.has_conversation_form,
        "{label} (page_size={page_size}): has_conversation_form diverged"
    );
    assert_eq!(
        paged.status, one_shot.status,
        "{label} (page_size={page_size}): status diverged"
    );
    assert_eq!(
        paged.permission_prompt, one_shot.permission_prompt,
        "{label} (page_size={page_size}): permission_prompt diverged"
    );
    assert_eq!(
        paged.agent_sent_files, one_shot.agent_sent_files,
        "{label} (page_size={page_size}): agent_sent_files diverged"
    );
    assert_eq!(
        paged.validate(),
        Ok(()),
        "{label} (page_size={page_size}): joined document failed validate"
    );
}

fn synthetic_claude_history(turns: usize, base_line: u64) -> TerminalLines {
    let mut raw = Vec::new();
    for t in 0..turns {
        raw.push(format!("❯ Check tide-pool station {t:04}"));
        raw.push(String::new());
        raw.push(format!(
            "● Verified **station_{t:04}** (`src/tide_{t:04}.rs`) with nominal pressure."
        ));
        raw.push(String::new());
        if t % 4 == 0 {
            raw.push(format!("● Bash(cargo test -p tide-pool -- station_{t:04})"));
            raw.push("  ⎿  \x1b[32mtest result: ok.\x1b[0m 8 passed; 0 failed".to_owned());
            raw.push(String::new());
        } else if t % 4 == 1 {
            raw.push("  ```rust".to_owned());
            raw.push(format!("  pub fn station_{t:04}_ok(level: f32) -> bool {{"));
            raw.push(format!("      level >= 0.0 && level <= {t}.0"));
            raw.push("  }".to_owned());
            raw.push("  ```".to_owned());
            raw.push(String::new());
        } else if t % 4 == 2 {
            raw.push("  ┌──────────┬────────┐".to_owned());
            raw.push("  │ Station  │ Status │".to_owned());
            raw.push("  ├──────────┼────────┤".to_owned());
            raw.push(format!("  │ S-{t:04}   │ ok     │"));
            raw.push("  └──────────┴────────┘".to_owned());
            raw.push(String::new());
        } else {
            for row in 0..4 {
                raw.push(format!(
                    "  \x1b[94mlet\x1b[39m v_{t}_{row}: \x1b[36mf32\x1b[39m = \x1b[31m{row}.0\x1b[39m;"
                ));
            }
            raw.push(String::new());
        }
    }
    TerminalLines::from_raw_lines(base_line, &raw)
}

fn synthetic_codex_history(turns: usize, base_line: u64) -> TerminalLines {
    let mut raw = Vec::new();
    for t in 0..turns {
        raw.push(format!("› Inspect tide-pool parcel {t:04}"));
        if t % 3 == 0 {
            raw.push("  including wrapped continuation line for parcel check.".to_owned());
        }
        raw.push(String::new());
        raw.push(format!("• Ran cargo test -p tide-pool -- parcel_{t:04}"));
        raw.push("  └ \x1b[32m4 passed\x1b[0m, 0 failed".to_owned());
        raw.push(String::new());
        raw.push(format!("• Parcel {t:04} passed all tide-pool checks."));
        raw.push(String::new());
    }
    TerminalLines::from_raw_lines(base_line, &raw)
}

#[test]
fn empty_history_matches_one_shot_across_page_sizes() {
    let empty = TerminalLines {
        base_line: 0,
        lines: Vec::new(),
    };
    for page_size in [1, 2, 7, 64, 512, 4_096] {
        assert_matches_one_shot("claude_empty", AgentKind::Claude, &empty, page_size);
        assert_matches_one_shot("codex_empty", AgentKind::Codex, &empty, page_size);
        let paged_doc = build_paged_document(AgentKind::Claude, &empty, page_size);
        assert_eq!(paged_doc.older_page_count(), 0);
        assert_eq!(paged_doc.total_block_count(), 0);
    }
}

#[test]
fn synthetic_claude_and_codex_histories_match_one_shot_across_required_page_sizes() {
    let claude = synthetic_claude_history(40, 100);
    let codex = synthetic_codex_history(40, 250);
    let claude_larger = claude.lines.len() + 128;
    let codex_larger = codex.lines.len() + 128;

    for &page_size in &[1, 2, 7, 64, 512, claude_larger] {
        assert_matches_one_shot("synthetic_claude", AgentKind::Claude, &claude, page_size);
    }
    for &page_size in &[1, 2, 7, 64, 512, codex_larger] {
        assert_matches_one_shot("synthetic_codex", AgentKind::Codex, &codex, page_size);
    }
}

fn check_all_page_sizes(label: &str, kind: AgentKind, raw: &[String]) {
    let input = TerminalLines::from_raw_lines(0, raw);
    for ps in 1..=input.lines.len() + 2 {
        assert_matches_one_shot(label, kind, &input, ps);
    }
}

fn check_code_and_ansi_across_page_edges() {
    let mut fenced_plain = Vec::new();
    for t in 0..4 {
        fenced_plain.push(format!("❯ Code {t}"));
        fenced_plain.push(String::new());
        fenced_plain.push(format!("● Snippet {t}:"));
        fenced_plain.push("  ```rust".to_owned());
        for i in 0..6 {
            fenced_plain.push(format!("  let x_{t}_{i} = {i};"));
        }
        fenced_plain.push("  ```".to_owned());
        fenced_plain.push(String::new());
    }
    check_all_page_sizes("fenced_plain", AgentKind::Claude, &fenced_plain);

    // Codex fenced code block containing column-0 `› ` marker (failing case on the old branch).
    let mut codex_fence_prompt = Vec::new();
    for t in 0..3 {
        codex_fence_prompt.push(format!("› Quote {t}"));
        codex_fence_prompt.push(String::new());
        codex_fence_prompt.push(format!("• Snippet {t}:"));
        codex_fence_prompt.push("  ```markdown".to_owned());
        codex_fence_prompt.push("  line a".to_owned());
        codex_fence_prompt.push("› fake codex prompt inside fence".to_owned());
        codex_fence_prompt.push("  line b".to_owned());
        codex_fence_prompt.push("  ```".to_owned());
        codex_fence_prompt.push(String::new());
    }
    let codex_fence_input = TerminalLines::from_raw_lines(0, &codex_fence_prompt);
    let raw_newer = parse_tail_history_page(
        AgentKind::Codex,
        &TerminalLines {
            base_line: 4,
            lines: codex_fence_input.lines[4..].to_vec(),
        },
    );
    let fake_join = first_turn_boundary_line(raw_newer.document()).expect("fake person inside fence");
    assert_eq!(fake_join, 5);
    let raw_older = parse_older_history_page(
        AgentKind::Codex,
        &TerminalLines {
            base_line: 0,
            lines: codex_fence_input.lines[..5].to_vec(),
        },
        codex_fence_input.lines.get(5),
        5,
    );
    assert!(!raw_older.sentinel_matched_person());
    assert_eq!(
        check_page_join(&raw_older, &raw_newer, 5),
        Err(ReparseReason::OpenFenceOrSentinelMismatch)
    );
    check_all_page_sizes("codex_fenced_prompt_marker", AgentKind::Codex, &codex_fence_prompt);

    // ANSI code block with global max_line_width coupling (failing case on the old branch).
    let mut ansi_coupling = vec![
        "❯ Turn 0 wide".to_owned(),
        String::new(),
        format!("● \x1b[32m{}\x1b[0m", "w".repeat(160)),
        String::new(),
    ];
    for t in 1..5 {
        ansi_coupling.push(format!("❯ Turn {t}"));
        ansi_coupling.push(String::new());
        ansi_coupling.push("● This is a moderately long line of text that approaches sixty chars".to_owned());
        ansi_coupling.push("  \x1b[36mlet\x1b[39m \x1b[33mval\x1b[39m = 42;".to_owned());
        ansi_coupling.push("  \x1b[36mlet\x1b[39m \x1b[33mval2\x1b[39m = 43;".to_owned());
        ansi_coupling.push(String::new());
    }
    check_all_page_sizes("ansi_max_width_coupling", AgentKind::Claude, &ansi_coupling);
}

fn check_tables_tools_and_prompts_across_page_edges() {
    let mut tables = Vec::new();
    for t in 0..3 {
        tables.push(format!("❯ Tables {t}"));
        tables.push(String::new());
        tables.push(format!("● Boxed {t}:"));
        tables.push("  ┌──────┬────────┐".to_owned());
        tables.push("  │ Zone │ Status │".to_owned());
        tables.push("  ├──────┼────────┤".to_owned());
        tables.push("  │ Z-1  │ ok     │".to_owned());
        tables.push("  └──────┴────────┘".to_owned());
        tables.push(String::new());
        tables.push("● Pipe:".to_owned());
        tables.push("  | ColA | ColB |".to_owned());
        tables.push("  |------|------|".to_owned());
        tables.push(format!("  | A-{t}  | B-{t}  |"));
        tables.push(String::new());
    }
    check_all_page_sizes("tables", AgentKind::Claude, &tables);

    let mut tools = Vec::new();
    for t in 0..3 {
        tools.push(format!("❯ Tools {t}"));
        tools.push(String::new());
        for c in 0..3 {
            tools.push(format!("● Bash(cargo test -p tide-pool -- t_{t}_{c})"));
            tools.push(format!("  ⎿  running {c} tests"));
            tools.push("     test result: ok.".to_owned());
            tools.push(String::new());
        }
        tools.push(format!("● Read(/home/demo/tide_{t}.png)"));
        tools.push(format!("  ⎿  Read /home/demo/tide_{t}.png (18 KB)"));
        tools.push(String::new());
        tools.push(format!("● [Image] /home/demo/out_{t}.png (12 KB)"));
        tools.push(String::new());
    }
    check_all_page_sizes("tool_run_and_embeds", AgentKind::Claude, &tools);

    // One-line tool call with image embed immediately followed by `❯ ` (0 blank lines).
    let mut tool_embed_bump = Vec::new();
    for t in 0..3 {
        tool_embed_bump.push(format!("❯ Tool bump {t}"));
        tool_embed_bump.push(String::new());
        tool_embed_bump.push(format!("● Read(/home/demo/bump_{t}.png)"));
    }
    tool_embed_bump.push("❯ Final prompt".to_owned());
    tool_embed_bump.push(String::new());
    tool_embed_bump.push("● Done.".to_owned());
    check_all_page_sizes("tool_embed_id_bump", AgentKind::Claude, &tool_embed_bump);

    let mut wrapped = Vec::new();
    for t in 0..4 {
        wrapped.push(format!("❯ Wrapped prompt line one for sector {t}"));
        wrapped.push("  wrapped continuation line two".to_owned());
        wrapped.push("  wrapped continuation line three.".to_owned());
        wrapped.push(String::new());
        wrapped.push(format!("● # Section {t}"));
        wrapped.push(String::new());
        wrapped.push("  - [x] completed check".to_owned());
        wrapped.push("  - [ ] pending check".to_owned());
        wrapped.push(String::new());
        wrapped.push("  ▎ quoted observation line 1".to_owned());
        wrapped.push("  ▎ quoted observation line 2".to_owned());
        wrapped.push(String::new());
    }
    check_all_page_sizes("wrapped_prompt_and_markdown", AgentKind::Claude, &wrapped);

    let mut codex_wrapped = Vec::new();
    for t in 0..4 {
        codex_wrapped.push(format!("› Wrapped codex prompt {t} line 1"));
        codex_wrapped.push("  codex continuation line 2".to_owned());
        codex_wrapped.push("  codex continuation line 3.".to_owned());
        codex_wrapped.push(String::new());
        codex_wrapped.push(format!("• Codex answer {t}."));
        codex_wrapped.push(String::new());
    }
    check_all_page_sizes("codex_wrapped_prompt", AgentKind::Codex, &codex_wrapped);
}

#[test]
fn every_block_kind_straddling_page_edge_matches_one_shot_for_all_page_sizes() {
    check_code_and_ansi_across_page_edges();
    check_tables_tools_and_prompts_across_page_edges();
}

#[test]
fn turn_longer_than_page_expands_cleanly_and_caps_at_max_history_page_lines() {
    // Part A: 140-line single turn (longer than page_size = 32 and 64, within MAX_HISTORY_PAGE_LINES).
    let mut raw = Vec::new();
    raw.push("❯ Summarize the tide-pool telemetry log".to_owned());
    raw.push(String::new());
    raw.push("● Detailed telemetry report:".to_owned());
    for i in 0..140usize {
        raw.push(format!("  Row {i:03}: tide height stable at 1.{i:03}m."));
    }
    raw.push(String::new());
    raw.push("❯ Confirm next reading".to_owned());
    raw.push(String::new());
    raw.push("● Next reading scheduled.".to_owned());
    let long_turn = TerminalLines::from_raw_lines(10, &raw);

    for ps in [7, 32, 64, 512] {
        assert_matches_one_shot("turn_longer_than_page", AgentKind::Claude, &long_turn, ps);
        let paged = build_paged_document(AgentKind::Claude, &long_turn, ps);
        assert!(
            paged.older_pages().iter().all(|p| !p.truncated_turn()),
            "turn within MAX_HISTORY_PAGE_LINES must not be marked truncated (ps={ps})"
        );
    }

    // Part B: 2,400-line single turn exceeding MAX_HISTORY_PAGE_LINES (1,999).
    let mut huge_raw = Vec::new();
    huge_raw.push("❯ Dump full 2400-line telemetry trace".to_owned());
    huge_raw.push(String::new());
    huge_raw.push("● Full trace:".to_owned());
    for i in 0..2_400usize {
        huge_raw.push(format!("  Trace line {i:04}: sensor reading ok."));
    }
    huge_raw.push(String::new());
    huge_raw.push("❯ Done".to_owned());
    huge_raw.push(String::new());
    huge_raw.push("● Confirmed.".to_owned());
    let huge_turn = TerminalLines::from_raw_lines(0, &huge_raw);

    let paged_huge = build_paged_document(AgentKind::Claude, &huge_turn, CONVERSATION_HISTORY_PAGE_LINES);
    let doc = paged_huge.to_document();
    assert_strictly_ascending_unique_ids(&doc.blocks, "turn_above_max_history_page_lines");
    assert!(
        paged_huge
            .older_pages()
            .iter()
            .chain(paged_huge.tail())
            .any(horizon_conversation::HistoryPage::truncated_turn),
        "turn exceeding MAX_HISTORY_PAGE_LINES must be marked truncated_turn"
    );
    assert!(
        paged_huge
            .older_pages()
            .iter()
            .all(|p| p.range().len() <= MAX_HISTORY_PAGE_LINES as u64),
        "no older page may exceed MAX_HISTORY_PAGE_LINES"
    );
}

#[test]
fn history_shrink_and_clear_boundary_reset_stale_pages_and_match_one_shot() {
    // 1. `/clear` split across banner and `❯ /clear` matches one-shot for all page sizes.
    let mut raw = Vec::new();
    for t in 0..5 {
        raw.push(format!("❯ Old turn {t}"));
        raw.push(String::new());
        raw.push(format!("● Old answer {t}."));
        raw.push(String::new());
    }
    raw.push(" \x1b[38;5;209m▐▛███▛█\x1b[0m   Claude Code v2.1.99".to_owned());
    raw.push(" \x1b[38;5;209m▝▜█████▛\x1b[0m  Opus 5.5 · Claude Max".to_owned());
    raw.push(String::new());
    raw.push("\x1b[38;5;250m❯ /clear\x1b[0m".to_owned());
    raw.push(String::new());
    for t in 0..3 {
        raw.push(format!("❯ Fresh turn {t}"));
        raw.push(String::new());
        raw.push(format!("● Fresh answer {t}."));
        raw.push(String::new());
    }
    let clear_input = TerminalLines::from_raw_lines(0, &raw);
    for ps in 1..=clear_input.lines.len() + 2 {
        assert_matches_one_shot("claude_clear_boundary", AgentKind::Claude, &clear_input, ps);
    }

    // 2. PagedDocument drops all stale older pages when a new tail shrinks after `/clear`.
    let long_history = synthetic_claude_history(120, 0);
    let mut paged = build_paged_document(AgentKind::Claude, &long_history, 128);
    assert!(paged.older_page_count() >= 3);

    let after_clear = TerminalLines::from_raw_lines(
        0,
        [
            " \x1b[38;5;209m▐▛███▛█\x1b[0m   Claude Code v2.1.99",
            " \x1b[38;5;209m▝▜█████▛\x1b[0m  Opus 5.5 · Claude Max",
            "",
            "\x1b[38;5;250m❯ /clear\x1b[0m",
            "",
            "❯ Fresh prompt after clear",
            "",
            "● Fresh reply after clear.",
        ],
    );
    let new_tail = parse_tail_history_page(AgentKind::Claude, &after_clear);
    assert!(paged.replace_tail(new_tail));
    assert_eq!(paged.older_page_count(), 0);
    assert_eq!(
        paged.to_document().blocks,
        build(AgentKind::Claude, &after_clear, None).blocks
    );
}

fn push_claude_turn(raw: &mut Vec<String>, label: &str, idx: usize) {
    raw.push(format!("❯ {label} prompt {idx:03}"));
    raw.push(String::new());
    raw.push(format!("● {label} answer {idx:03} verified."));
    raw.push(String::new());
}

fn push_claude_clear(raw: &mut Vec<String>) -> usize {
    raw.push(" \x1b[38;5;209m▐▛███▛█\x1b[0m   Claude Code v2.1.99".to_owned());
    raw.push(" \x1b[38;5;209m▝▜█████▛\x1b[0m  Opus 5.5 · Claude Max".to_owned());
    raw.push(String::new());
    let clear_idx = raw.len();
    raw.push("\x1b[38;5;250m❯ /clear\x1b[0m".to_owned());
    raw.push(String::new());
    clear_idx
}

fn slice_terminal_lines(full: &TerminalLines, start_rel: usize, end_rel: usize) -> TerminalLines {
    TerminalLines {
        base_line: full.base_line.saturating_add(start_rel as u64),
        lines: full.lines[start_rel..end_rel].to_vec(),
    }
}

fn assert_doc_equals_one_shot_slice(
    label: &str,
    actual: &horizon_conversation::ConversationDocument,
    full: &TerminalLines,
    loaded_start_rel: usize,
) {
    let slice = slice_terminal_lines(full, loaded_start_rel, full.lines.len());
    let expected = build(AgentKind::Claude, &slice, None);
    assert_strictly_ascending_unique_ids(&actual.blocks, label);
    assert_eq!(actual.blocks, expected.blocks, "{label}: blocks diverged from one-shot");
    assert_eq!(
        actual.has_conversation_form, expected.has_conversation_form,
        "{label}: has_conversation_form diverged"
    );
    assert_eq!(actual.status, expected.status, "{label}: status diverged");
    assert_eq!(
        actual.permission_prompt, expected.permission_prompt,
        "{label}: permission_prompt diverged"
    );
    assert_eq!(
        actual.agent_sent_files, expected.agent_sent_files,
        "{label}: agent_sent_files diverged"
    );
    assert_eq!(actual.validate(), Ok(()), "{label}: document failed validate");
}

#[derive(Clone, Copy, Debug)]
enum ClearPlacement {
    InsideTail,
    AtPageEdge { banner_offset: usize },
    OnePageBack,
    SeveralPagesBack { pages_back: usize },
    TwoClears { second_pages_back: usize },
}

fn build_claude_history_with_clear(
    placement: ClearPlacement,
    pre_turns: usize,
    page_size: usize,
    base_line: u64,
) -> (TerminalLines, usize) {
    let turns_per_page = (page_size / 4).max(2);
    let mut raw = Vec::new();
    for i in 0..pre_turns.max(2) {
        push_claude_turn(&mut raw, "pre", i);
    }

    let latest_clear_rel = match placement {
        ClearPlacement::InsideTail => {
            let clear_rel = push_claude_clear(&mut raw);
            let post_turns = (turns_per_page / 2).max(1);
            for i in 0..post_turns {
                push_claude_turn(&mut raw, "tail-post", i);
            }
            clear_rel
        }
        ClearPlacement::AtPageEdge { banner_offset } => {
            let clear_rel = push_claude_clear(&mut raw);
            // Set tail length so `total - page_size` lands at `clear_rel - 3 + banner_offset`.
            let desired_tail_start = clear_rel.saturating_sub(3) + (banner_offset % 4);
            let desired_total = desired_tail_start + page_size;
            let mut extra = 0usize;
            while raw.len() + 4 <= desired_total {
                push_claude_turn(&mut raw, "edge-post", extra);
                extra += 1;
            }
            while raw.len() < desired_total {
                raw.push(String::new());
            }
            clear_rel
        }
        ClearPlacement::OnePageBack => {
            let clear_rel = push_claude_clear(&mut raw);
            let post_turns = turns_per_page + (turns_per_page / 2).max(2);
            for i in 0..post_turns {
                push_claude_turn(&mut raw, "one-back", i);
            }
            clear_rel
        }
        ClearPlacement::SeveralPagesBack { pages_back } => {
            let clear_rel = push_claude_clear(&mut raw);
            let post_turns = turns_per_page * pages_back.clamp(2, 5) + 2;
            for i in 0..post_turns {
                push_claude_turn(&mut raw, "several-back", i);
            }
            clear_rel
        }
        ClearPlacement::TwoClears { second_pages_back } => {
            let _first_clear = push_claude_clear(&mut raw);
            for i in 0..(turns_per_page + 2) {
                push_claude_turn(&mut raw, "mid", i);
            }
            let second_clear = push_claude_clear(&mut raw);
            let post_turns = if second_pages_back == 0 {
                (turns_per_page / 2).max(1)
            } else {
                turns_per_page * second_pages_back.min(3) + 2
            };
            for i in 0..post_turns {
                push_claude_turn(&mut raw, "final", i);
            }
            second_clear
        }
    };

    (TerminalLines::from_raw_lines(base_line, &raw), latest_clear_rel)
}

fn assert_built_clear_refusal(label: &str, full: &TerminalLines, page_size: usize) {
    let base_line = full.base_line;
    let mut built = build_paged_document(AgentKind::Claude, full, page_size);
    assert_doc_equals_one_shot_slice(&format!("{label}/build_paged"), &built.to_document(), full, 0);
    let built_start_abs = built
        .older_pages()
        .front()
        .or_else(|| built.tail())
        .expect("built page")
        .range()
        .start_line;
    if built_start_abs > base_line {
        let built_start_rel = usize::try_from(built_start_abs - base_line).expect("built_start_rel");
        let prev_start = built_start_rel.saturating_sub(page_size);
        let pre = parse_older_history_page(
            AgentKind::Claude,
            &slice_terminal_lines(full, prev_start, built_start_rel),
            full.lines.get(built_start_rel),
            built_start_abs,
        );
        assert!(
            !built.insert_older_page(pre),
            "{label}: insert_older_page before built cleared page must be refused"
        );
        assert_doc_equals_one_shot_slice(&format!("{label}/build_after_refuse"), &built.to_document(), full, 0);
    }
}

fn exercise_midway_window_release_and_reload(label: &str, step: usize, doc: &mut PagedDocument, full: &TerminalLines) {
    let base_line = full.base_line;
    let tail_range = doc.tail().expect("tail").range();
    let mid_released = doc.enforce_window(tail_range, 1);
    assert!(
        !mid_released.is_empty(),
        "{label}/step{step}: expected midway window release to drop at least one older page"
    );
    let rem_start_abs = doc
        .older_pages()
        .front()
        .or_else(|| doc.tail())
        .expect("remaining")
        .range()
        .start_line;
    let rem_start_rel = usize::try_from(rem_start_abs - base_line).expect("rem_start_rel");
    assert_doc_equals_one_shot_slice(
        &format!("{label}/step{step}/mid_release"),
        &doc.to_document(),
        full,
        rem_start_rel,
    );
    for &range in mid_released.iter().rev() {
        let s = usize::try_from(range.start_line - base_line).expect("mid reload start");
        let e = usize::try_from(range.end_line - base_line).expect("mid reload end");
        let reloaded = parse_older_history_page(
            AgentKind::Claude,
            &slice_terminal_lines(full, s, e),
            full.lines.get(e),
            range.end_line,
        );
        assert!(doc.insert_older_page(reloaded));
        assert_doc_equals_one_shot_slice(
            &format!("{label}/step{step}/mid_reload_{s}_{e}"),
            &doc.to_document(),
            full,
            s,
        );
    }
}

fn assert_pre_clear_refused_at_front(
    label: &str,
    step: usize,
    doc: &mut PagedDocument,
    full: &TerminalLines,
    page_size: usize,
    front_start_abs: u64,
    front_first_person: Option<u64>,
) {
    let base_line = full.base_line;
    let front_start_rel = usize::try_from(front_start_abs - base_line).expect("front_start_rel");
    if front_start_rel > 0 {
        let prev_start = front_start_rel.saturating_sub(page_size);
        let pre_clear = parse_older_history_page(
            AgentKind::Claude,
            &slice_terminal_lines(full, prev_start, front_start_rel),
            full.lines.get(front_start_rel),
            front_start_abs,
        );
        assert!(
            !doc.insert_older_page(pre_clear),
            "{label}/step{step}: insert_older_page must refuse pre-clear page before cleared older/tail page"
        );
        assert_doc_equals_one_shot_slice(&format!("{label}/step{step}/after_refuse"), &doc.to_document(), full, 0);
    }
    if let Some(person_abs) = front_first_person
        && person_abs > front_start_abs
    {
        let person_rel = usize::try_from(person_abs - base_line).expect("person_rel");
        let prev_start = front_start_rel.saturating_sub(page_size);
        let pre_to_person = parse_older_history_page(
            AgentKind::Claude,
            &slice_terminal_lines(full, prev_start, person_rel),
            full.lines.get(person_rel),
            person_abs,
        );
        assert!(
            !doc.insert_older_page(pre_to_person),
            "{label}/step{step}: insert_older_page ending at post-clear Person must be refused"
        );
        assert_doc_equals_one_shot_slice(
            &format!("{label}/step{step}/after_person_refuse"),
            &doc.to_document(),
            full,
            0,
        );
    }
}

fn exercise_post_clear_window_release_and_reload(
    label: &str,
    doc: &mut PagedDocument,
    full: &TerminalLines,
    latest_clear_rel: usize,
) {
    if doc.older_page_count() == 0 {
        return;
    }
    let base_line = full.base_line;
    let tail_range = doc.tail().expect("tail").range();
    let keep_older = doc.older_page_count() / 2;
    let released = doc.enforce_window(tail_range, keep_older);
    assert!(
        !released.is_empty(),
        "{label}: expected window release to drop divider page"
    );

    let remaining_start_abs = doc
        .older_pages()
        .front()
        .or_else(|| doc.tail())
        .expect("remaining")
        .range()
        .start_line;
    let remaining_start_rel = usize::try_from(remaining_start_abs - base_line).expect("remaining_start_rel");
    assert_doc_equals_one_shot_slice(
        &format!("{label}/after_window_release"),
        &doc.to_document(),
        full,
        remaining_start_rel,
    );

    let pre_clear_end_rel = latest_clear_rel.saturating_sub(3);
    if pre_clear_end_rel > 0 {
        let pre_clear_abs = base_line.saturating_add(pre_clear_end_rel as u64);
        let pre_clear = parse_older_history_page(
            AgentKind::Claude,
            &slice_terminal_lines(full, 0, pre_clear_end_rel),
            full.lines.get(pre_clear_end_rel),
            pre_clear_abs,
        );
        assert!(
            !doc.insert_older_page(pre_clear),
            "{label}: insert_older_page must refuse pre-clear page even after enforce_window released the divider page"
        );
        let banner_cut_end_rel = usize::try_from(released[0].end_line - base_line).expect("banner_cut_end_rel");
        if latest_clear_rel < banner_cut_end_rel {
            let banner_cut = parse_older_history_page(
                AgentKind::Claude,
                &slice_terminal_lines(full, latest_clear_rel, banner_cut_end_rel),
                full.lines.get(banner_cut_end_rel),
                released[0].end_line,
            );
            assert!(!banner_cut.has_clear_divider());
            assert!(
                !doc.insert_older_page(banner_cut),
                "{label}: insert_older_page must refuse banner-split slice starting at clear line while divider page is released"
            );
        }
        assert_doc_equals_one_shot_slice(
            &format!("{label}/after_released_refuse"),
            &doc.to_document(),
            full,
            remaining_start_rel,
        );
    }

    for &range in released.iter().rev() {
        let s = usize::try_from(range.start_line - base_line).expect("reload start");
        let e = usize::try_from(range.end_line - base_line).expect("reload end");
        let reloaded = parse_older_history_page(
            AgentKind::Claude,
            &slice_terminal_lines(full, s, e),
            full.lines.get(e),
            range.end_line,
        );
        assert!(
            doc.insert_older_page(reloaded),
            "{label}: reloading released page {range:?} must succeed"
        );
        assert_doc_equals_one_shot_slice(&format!("{label}/reload_{s}_{e}"), &doc.to_document(), full, s);
    }

    assert_doc_equals_one_shot_slice(&format!("{label}/after_full_reload"), &doc.to_document(), full, 0);

    if pre_clear_end_rel > 0 {
        let pre_clear_abs = base_line.saturating_add(pre_clear_end_rel as u64);
        let pre_clear = parse_older_history_page(
            AgentKind::Claude,
            &slice_terminal_lines(full, 0, pre_clear_end_rel),
            full.lines.get(pre_clear_end_rel),
            pre_clear_abs,
        );
        assert!(
            !doc.insert_older_page(pre_clear),
            "{label}: insert_older_page must refuse pre-clear page after reloading divider page"
        );
        assert_doc_equals_one_shot_slice(&format!("{label}/after_reload_refuse"), &doc.to_document(), full, 0);
    }
}

fn exercise_caller_paged_clear_sequence(label: &str, full: &TerminalLines, page_size: usize, latest_clear_rel: usize) {
    let total = full.lines.len();
    let base_line = full.base_line;

    assert_built_clear_refusal(label, full, page_size);

    let tail_start_rel = total.saturating_sub(page_size.min(total));
    let mut doc = PagedDocument::parse_tail(AgentKind::Claude, &slice_terminal_lines(full, tail_start_rel, total));
    assert_doc_equals_one_shot_slice(&format!("{label}/tail"), &doc.to_document(), full, tail_start_rel);

    let mut step = 0usize;
    let mut did_midway_release = false;
    loop {
        step += 1;
        assert!(step <= total + 4, "{label}: backward paging did not terminate");
        let front = doc.older_pages().front().or_else(|| doc.tail()).expect("front page");
        let front_start_abs = front.range().start_line;
        let front_end_abs = front.range().end_line;
        let front_start_rel = usize::try_from(front_start_abs - base_line).expect("front_start_rel");
        let front_end_rel = usize::try_from(front_end_abs - base_line).expect("front_end_rel");
        let front_has_clear = front.has_clear_divider();
        let front_first_person = front.first_turn_boundary_line();

        if !did_midway_release && !front_has_clear && doc.older_page_count() >= 2 {
            did_midway_release = true;
            exercise_midway_window_release_and_reload(label, step, &mut doc, full);
        }

        if front_has_clear {
            assert_pre_clear_refused_at_front(
                label,
                step,
                &mut doc,
                full,
                page_size,
                front_start_abs,
                front_first_person,
            );
            break;
        }
        if front_start_rel == 0 {
            break;
        }

        let join_rel = front_first_person
            .and_then(|line| usize::try_from(line - base_line).ok())
            .filter(|&rel| rel >= front_start_rel && rel < total)
            .unwrap_or(front_start_rel);
        let prev_start = front_start_rel.saturating_sub(page_size);
        let join_abs = base_line.saturating_add(join_rel as u64);
        let older = parse_older_history_page(
            AgentKind::Claude,
            &slice_terminal_lines(full, prev_start, join_rel),
            full.lines.get(join_rel),
            join_abs,
        );

        if older.sentinel_matched_person() {
            assert!(
                doc.insert_older_page(older),
                "{label}/step{step}: expected post-clear older page [{prev_start}..{join_rel}) to insert"
            );
        } else if doc.older_page_count() == 0 {
            let merged_tail =
                parse_tail_history_page(AgentKind::Claude, &slice_terminal_lines(full, prev_start, total));
            assert!(doc.replace_tail(merged_tail));
        } else {
            let tail_end = doc.tail().expect("tail").range().end_line;
            let keep_newer = LineRange::new(front_end_abs, tail_end);
            let dropped = doc.enforce_window(keep_newer, doc.older_page_count().saturating_sub(1));
            assert_eq!(dropped, vec![LineRange::new(front_start_abs, front_end_abs)]);
            let merged = parse_older_history_page(
                AgentKind::Claude,
                &slice_terminal_lines(full, prev_start, front_end_rel),
                full.lines.get(front_end_rel),
                front_end_abs,
            );
            assert!(doc.insert_older_page(merged));
        }

        let loaded_start_abs = doc
            .older_pages()
            .front()
            .or_else(|| doc.tail())
            .expect("loaded")
            .range()
            .start_line;
        let loaded_start_rel = usize::try_from(loaded_start_abs - base_line).expect("loaded_start_rel");
        assert_doc_equals_one_shot_slice(
            &format!("{label}/step{step}/loaded"),
            &doc.to_document(),
            full,
            loaded_start_rel,
        );
    }

    assert_doc_equals_one_shot_slice(&format!("{label}/after_paging"), &doc.to_document(), full, 0);
    exercise_post_clear_window_release_and_reload(label, &mut doc, full, latest_clear_rel);
}

fn check_replace_tail_clear_mirror_cases() {
    let (two_clear_full, second_clear_rel) =
        build_claude_history_with_clear(ClearPlacement::TwoClears { second_pages_back: 2 }, 4, 24, 50);
    let first_clear_end = second_clear_rel.saturating_sub(3);
    let first_clear_tail_start = first_clear_end.saturating_sub(16);
    let mut doc = PagedDocument::parse_tail(
        AgentKind::Claude,
        &slice_terminal_lines(&two_clear_full, first_clear_tail_start, first_clear_end),
    );
    let first_older = parse_older_history_page(
        AgentKind::Claude,
        &slice_terminal_lines(&two_clear_full, 0, first_clear_tail_start),
        two_clear_full.lines.get(first_clear_tail_start),
        50 + first_clear_tail_start as u64,
    );
    assert!(first_older.has_clear_divider());
    assert!(doc.insert_older_page(first_older));
    assert_eq!(doc.older_page_count(), 1);
    assert!(doc.older_pages()[0].has_clear_divider());

    let mid_tail = parse_tail_history_page(
        AgentKind::Claude,
        &slice_terminal_lines(&two_clear_full, first_clear_tail_start, first_clear_end),
    );
    assert!(!doc.replace_tail(mid_tail));
    assert_eq!(doc.older_page_count(), 1);

    let second_tail = parse_tail_history_page(
        AgentKind::Claude,
        &slice_terminal_lines(&two_clear_full, first_clear_tail_start, two_clear_full.lines.len()),
    );
    assert!(second_tail.has_clear_divider());
    assert!(doc.replace_tail(second_tail));
    assert_eq!(doc.older_page_count(), 0);
    assert_doc_equals_one_shot_slice("replace_tail_second_clear", &doc.to_document(), &two_clear_full, 0);

    let stale_older = parse_older_history_page(
        AgentKind::Claude,
        &slice_terminal_lines(&two_clear_full, 0, first_clear_tail_start),
        two_clear_full.lines.get(first_clear_tail_start),
        50 + first_clear_tail_start as u64,
    );
    assert!(!doc.insert_older_page(stale_older));

    // Tail slides forward past its own clear divider without a new clear.
    let (slide_full, slide_clear_rel) =
        build_claude_history_with_clear(ClearPlacement::SeveralPagesBack { pages_back: 2 }, 4, 24, 0);
    let mut slide_doc = PagedDocument::parse_tail(
        AgentKind::Claude,
        &slice_terminal_lines(&slide_full, 0, slide_clear_rel + 12),
    );
    assert!(slide_doc.tail().expect("tail").has_clear_divider());
    let slid_tail_start = slide_clear_rel + 10;
    let slid_tail = parse_tail_history_page(
        AgentKind::Claude,
        &slice_terminal_lines(&slide_full, slid_tail_start, slide_full.lines.len()),
    );
    assert!(!slid_tail.has_clear_divider());
    assert!(slide_doc.replace_tail(slid_tail));
    let slide_pre = parse_older_history_page(
        AgentKind::Claude,
        &slice_terminal_lines(&slide_full, 0, slide_clear_rel - 3),
        slide_full.lines.get(slide_clear_rel - 3),
        (slide_clear_rel - 3) as u64,
    );
    assert!(!slide_doc.insert_older_page(slide_pre));
    let slide_divider_page = parse_older_history_page(
        AgentKind::Claude,
        &slice_terminal_lines(&slide_full, slide_clear_rel - 3, slid_tail_start),
        slide_full.lines.get(slid_tail_start),
        slid_tail_start as u64,
    );
    assert!(slide_divider_page.has_clear_divider());
    assert!(slide_doc.insert_older_page(slide_divider_page));
    assert_doc_equals_one_shot_slice("slide_tail_reloaded_divider", &slide_doc.to_document(), &slide_full, 0);
}

fn check_disproved_quoted_clear_mirror_case() {
    // Closing code fence proves the 3-row banner + `/clear` were quoted inside code, lifting the clear floor.
    let mut quoted_clear_raw = vec![
        "❯ Pre turn".to_owned(),
        String::new(),
        "● Pre answer.".to_owned(),
        String::new(),
        "❯ Show clear example".to_owned(),
        String::new(),
        "● Example:".to_owned(),
        "  ```text".to_owned(),
        " \x1b[38;5;209m▐▛███▛█\x1b[0m   Claude Code v2.1.99".to_owned(),
        "\x1b[38;5;209m▝▜█████▛\x1b[0m  Opus 5.5 · Claude Max".to_owned(),
        " \x1b[38;5;209m▝▝   ▝▝\x1b[0m   ~/tide-pool".to_owned(),
        String::new(),
        "\x1b[38;5;250m❯ /clear\x1b[0m".to_owned(),
        String::new(),
        "  after".to_owned(),
    ];
    let fence_start_rel = 4usize;
    let before_close = TerminalLines::from_raw_lines(0, &quoted_clear_raw);
    let mut fenced_doc = PagedDocument::parse_tail(
        AgentKind::Claude,
        &slice_terminal_lines(&before_close, fence_start_rel, before_close.lines.len()),
    );
    assert!(fenced_doc.tail().expect("tail").has_clear_divider());
    quoted_clear_raw.push("  ```".to_owned());
    quoted_clear_raw.push(String::new());
    let after_close = TerminalLines::from_raw_lines(0, &quoted_clear_raw);
    let disproved_tail = parse_tail_history_page(
        AgentKind::Claude,
        &slice_terminal_lines(&after_close, fence_start_rel, after_close.lines.len()),
    );
    assert!(!disproved_tail.has_clear_divider());
    assert!(fenced_doc.replace_tail(disproved_tail));
    let pre_fence_page = parse_older_history_page(
        AgentKind::Claude,
        &slice_terminal_lines(&after_close, 0, fence_start_rel),
        after_close.lines.get(fence_start_rel),
        fence_start_rel as u64,
    );
    assert!(fenced_doc.insert_older_page(pre_fence_page));
    assert_doc_equals_one_shot_slice("disproved_quoted_clear", &fenced_doc.to_document(), &after_close, 0);
}

fn check_evict_and_reset_clear_mirror_cases() {
    let (evict_full, clear_rel) =
        build_claude_history_with_clear(ClearPlacement::SeveralPagesBack { pages_back: 3 }, 4, 24, 200);
    let clear_abs = 200 + clear_rel as u64;
    let total = evict_full.lines.len();
    let tail_start = total - 24;
    let mut evict_doc =
        PagedDocument::parse_tail(AgentKind::Claude, &slice_terminal_lines(&evict_full, tail_start, total));
    let mid_start = tail_start - 24;
    let mid_page = parse_older_history_page(
        AgentKind::Claude,
        &slice_terminal_lines(&evict_full, mid_start, tail_start),
        evict_full.lines.get(tail_start),
        200 + tail_start as u64,
    );
    assert!(evict_doc.insert_older_page(mid_page));
    let clear_page_start = clear_rel - 3;
    let clear_page = parse_older_history_page(
        AgentKind::Claude,
        &slice_terminal_lines(&evict_full, clear_page_start, mid_start),
        evict_full.lines.get(mid_start),
        200 + mid_start as u64,
    );
    assert!(clear_page.has_clear_divider());
    assert!(evict_doc.insert_older_page(clear_page));
    let one_shot_evict = build(AgentKind::Claude, &evict_full, None);

    assert!(!evict_doc.evict_before_line(clear_abs));
    assert!(evict_doc.older_pages()[0].has_clear_divider());

    let past_divider = clear_abs + 2;
    assert!(evict_doc.evict_before_line(past_divider));
    assert!(!evict_doc.older_pages()[0].has_clear_divider());
    let expected_evicted = evict_blocks_before(&one_shot_evict, past_divider).expect("evicted");
    assert_eq!(evict_doc.to_document().blocks, expected_evicted.blocks);

    let pre_evict = parse_older_history_page(
        AgentKind::Claude,
        &slice_terminal_lines(&evict_full, 0, clear_page_start),
        evict_full.lines.get(clear_page_start),
        200 + clear_page_start as u64,
    );
    assert!(
        !evict_doc.insert_older_page(pre_evict),
        "pre-clear page must remain refused after evict_before_line crosses the divider"
    );

    let mut tail_only = PagedDocument::parse_tail(AgentKind::Claude, &evict_full);
    assert!(tail_only.tail().expect("tail").has_clear_divider());
    assert!(tail_only.evict_before_line(past_divider));
    assert!(!tail_only.tail().expect("tail").has_clear_divider());
    assert_eq!(tail_only.to_document().blocks, expected_evicted.blocks);
    let pre_tail_evict = parse_older_history_page(
        AgentKind::Claude,
        &slice_terminal_lines(&evict_full, 0, clear_page_start),
        evict_full.lines.get(clear_page_start),
        200 + clear_page_start as u64,
    );
    assert!(
        !tail_only.insert_older_page(pre_tail_evict),
        "pre-clear page must remain refused after evict_before_line crosses tail divider"
    );
    assert!(tail_only.evict_before_line(200 + total as u64 + 10));
    assert_eq!(tail_only.to_document().blocks, Vec::new());
    assert!(!tail_only.to_document().has_conversation_form);

    let fresh_history = synthetic_claude_history(12, 0);
    let fresh_tail_start = fresh_history.lines.len() - 24;
    let fresh_tail = parse_tail_history_page(
        AgentKind::Claude,
        &slice_terminal_lines(&fresh_history, fresh_tail_start, fresh_history.lines.len()),
    );
    evict_doc.reset_for_history_shrink(fresh_tail);
    assert_eq!(evict_doc.older_page_count(), 0);
    let fresh_join = first_turn_boundary_line(evict_doc.tail().expect("fresh tail").document()).expect("fresh person");
    let fresh_join_rel = usize::try_from(fresh_join).expect("fresh_join_rel");
    let fresh_older = parse_older_history_page(
        AgentKind::Claude,
        &slice_terminal_lines(&fresh_history, 0, fresh_join_rel),
        fresh_history.lines.get(fresh_join_rel),
        fresh_join,
    );
    assert!(
        evict_doc.insert_older_page(fresh_older),
        "fresh non-cleared session after reset_for_history_shrink must accept older pages"
    );
    assert_doc_equals_one_shot_slice(
        "after_reset_for_history_shrink",
        &evict_doc.to_document(),
        &fresh_history,
        0,
    );
}

#[test]
fn clear_divider_in_older_page_and_mirror_cases_preserve_one_shot_invariant() {
    for (name, placement) in [
        ("inside_tail", ClearPlacement::InsideTail),
        ("at_edge_banner0", ClearPlacement::AtPageEdge { banner_offset: 0 }),
        ("at_edge_banner1", ClearPlacement::AtPageEdge { banner_offset: 1 }),
        ("at_edge_blank", ClearPlacement::AtPageEdge { banner_offset: 2 }),
        ("at_edge_clear_line", ClearPlacement::AtPageEdge { banner_offset: 3 }),
        ("one_page_back", ClearPlacement::OnePageBack),
        ("several_pages_back", ClearPlacement::SeveralPagesBack { pages_back: 3 }),
        ("two_clears_back", ClearPlacement::TwoClears { second_pages_back: 2 }),
        ("two_clears_tail", ClearPlacement::TwoClears { second_pages_back: 0 }),
    ] {
        let (full, latest_clear_rel) = build_claude_history_with_clear(placement, 5, 24, 100);
        exercise_caller_paged_clear_sequence(name, &full, 24, latest_clear_rel);
    }

    check_replace_tail_clear_mirror_cases();
    check_disproved_quoted_clear_mirror_case();
    check_evict_and_reset_clear_mirror_cases();
}

#[test]
fn build_paged_document_with_clear_beyond_max_parsed_lines_keeps_divider_and_stops() {
    // History > ReaderLimits::MAX_PARSED_LINES with `/clear` more than 2,000 lines from the tail.
    let mut raw = Vec::new();
    for i in 0..150 {
        push_claude_turn(&mut raw, "ancient", i);
    }
    let clear_rel = push_claude_clear(&mut raw);
    for i in 0..620 {
        push_claude_turn(&mut raw, "post-long", i);
    }
    let full = TerminalLines::from_raw_lines(0, &raw);
    assert!(
        full.lines.len().saturating_sub(clear_rel) > ReaderLimits::MAX_PARSED_LINES,
        "post-clear tail must exceed ReaderLimits::MAX_PARSED_LINES"
    );

    let mut paged = build_paged_document(AgentKind::Claude, &full, CONVERSATION_HISTORY_PAGE_LINES);
    let doc = paged.to_document();
    assert_strictly_ascending_unique_ids(&doc.blocks, "clear_beyond_max_parsed");
    assert_eq!(
        doc.blocks.first().map(|b| b.id.line()),
        Some(clear_rel as u64),
        "joined document must start at the Conversation cleared divider and contain zero pre-clear blocks"
    );
    assert!(
        paged
            .older_pages()
            .front()
            .is_some_and(horizon_conversation::HistoryPage::has_clear_divider),
        "oldest loaded page must hold the clear divider"
    );
    assert!(
        !paged.tail().expect("tail").has_clear_divider(),
        "tail must not hold the clear divider when clear is >2000 lines back"
    );

    // Trying to insert a pre-clear page before older_pages[0] must be refused!
    let front_start = usize::try_from(paged.older_pages()[0].range().start_line).expect("front_start");
    assert!(front_start > 0);
    let pre = parse_older_history_page(
        AgentKind::Claude,
        &slice_terminal_lines(&full, front_start.saturating_sub(256), front_start),
        full.lines.get(front_start),
        front_start as u64,
    );
    assert!(!paged.insert_older_page(pre));
    assert_eq!(
        paged.to_document().blocks.first().map(|b| b.id.line()),
        Some(clear_rel as u64)
    );

    // History > ReaderLimits::MAX_PARSED_LINES ending right after `/clear` (no post-clear Person):
    // must stop cleanly at the clear divider without falsely setting truncated_turn.
    let mut clear_at_end = Vec::new();
    for i in 0..600 {
        push_claude_turn(&mut clear_at_end, "old-end", i);
    }
    let end_clear_rel = push_claude_clear(&mut clear_at_end);
    let clear_end_full = TerminalLines::from_raw_lines(0, &clear_at_end);
    assert!(clear_end_full.lines.len() > ReaderLimits::MAX_PARSED_LINES);
    let paged_end_clear = build_paged_document(AgentKind::Claude, &clear_end_full, CONVERSATION_HISTORY_PAGE_LINES);
    assert_eq!(paged_end_clear.older_page_count(), 0);
    assert!(!paged_end_clear.tail().expect("tail").truncated_turn());
    assert_eq!(
        paged_end_clear.to_document().blocks.first().map(|b| b.id.line()),
        Some(end_clear_rel as u64)
    );
    assert_eq!(
        paged_end_clear.to_document().blocks,
        build(AgentKind::Claude, &clear_end_full, None).blocks
    );
}

#[test]
fn sentinel_none_and_tail_page_do_not_pass_check_page_join_and_insert_does_not_mutate_non_neighbor_tail() {
    let full = synthetic_claude_history(20, 0);
    let total = full.lines.len();
    let tail_start = total - 24;
    let tail = parse_tail_history_page(AgentKind::Claude, &slice_terminal_lines(&full, tail_start, total));
    let join_line = first_turn_boundary_line(tail.document()).expect("tail person");
    let join_rel = usize::try_from(join_line).expect("join_rel");

    // Older page parsed without trailing sentinel must report sentinel_matched_person == false.
    let unsentinelized = parse_older_history_page(
        AgentKind::Claude,
        &slice_terminal_lines(&full, 0, join_rel),
        None,
        join_line,
    );
    assert!(!unsentinelized.sentinel_matched_person());
    assert_eq!(
        check_page_join(&unsentinelized, &tail, join_line),
        Err(ReparseReason::OpenFenceOrSentinelMismatch)
    );
    assert!(!tail.sentinel_matched_person());

    // Inserting an older page at insert_idx < older_pages.len() that overlaps past older_pages[0]
    // into tail must not trim tail when older_pages[0] is the immediate right neighbor.
    let mut doc = PagedDocument::from_tail(tail.clone());
    let mid_start = join_rel - 24;
    let mid_page = parse_older_history_page(
        AgentKind::Claude,
        &slice_terminal_lines(&full, mid_start, join_rel),
        full.lines.get(join_rel),
        join_line,
    );
    assert!(doc.insert_older_page(mid_page));
    let tail_blocks_before = doc.tail().expect("tail").blocks().to_vec();
    let spanning = parse_older_history_page(
        AgentKind::Claude,
        &slice_terminal_lines(&full, 0, total - 4),
        full.lines.get(total - 4),
        (total - 4) as u64,
    );
    assert!(doc.insert_older_page(spanning));
    assert_eq!(
        doc.tail().expect("tail").blocks(),
        tail_blocks_before.as_slice(),
        "tail must not be trimmed when insert_idx < older_pages.len()"
    );

    // Inserting a slice that starts strictly inside tail must not carve a hole out of tail.
    let mut hole_doc = PagedDocument::from_tail(tail.clone());
    let tail_before_hole = hole_doc.tail().expect("tail").blocks().to_vec();
    let inside_start = tail_start + 4;
    let inside_end = first_turn_boundary_line(&build(
        AgentKind::Claude,
        &slice_terminal_lines(&full, inside_start + 2, total),
        None,
    ))
    .expect("person inside tail");
    let inside_end_rel = usize::try_from(inside_end).expect("inside_end_rel");
    let inside_page = parse_older_history_page(
        AgentKind::Claude,
        &slice_terminal_lines(&full, inside_start, inside_end_rel),
        full.lines.get(inside_end_rel),
        inside_end,
    );
    assert!(!hole_doc.insert_older_page(inside_page));
    assert_eq!(hole_doc.tail().expect("tail").blocks(), tail_before_hole.as_slice());

    // Re-inserting an overlapping slice holding the SAME clear divider must not clobber the
    // already-loaded wider divider page.
    let (same_clear_full, same_clear_rel) = build_claude_history_with_clear(ClearPlacement::OnePageBack, 4, 24, 0);
    let same_total = same_clear_full.lines.len();
    let same_tail_start = same_total - 20;
    let mut same_doc = PagedDocument::parse_tail(
        AgentKind::Claude,
        &slice_terminal_lines(&same_clear_full, same_tail_start, same_total),
    );
    let wide_clear = parse_older_history_page(
        AgentKind::Claude,
        &slice_terminal_lines(&same_clear_full, same_clear_rel - 3, same_tail_start),
        same_clear_full.lines.get(same_tail_start),
        same_tail_start as u64,
    );
    assert!(wide_clear.has_clear_divider());
    let wide_blocks = wide_clear.blocks().to_vec();
    assert!(same_doc.insert_older_page(wide_clear));
    let narrow_same_clear = parse_older_history_page(
        AgentKind::Claude,
        &slice_terminal_lines(&same_clear_full, same_clear_rel - 2, same_clear_rel + 6),
        same_clear_full.lines.get(same_clear_rel + 6),
        (same_clear_rel + 6) as u64,
    );
    assert!(!same_doc.insert_older_page(narrow_same_clear));
    assert_eq!(same_doc.older_pages().len(), 1);
    assert_eq!(same_doc.older_pages()[0].blocks(), wide_blocks.as_slice());
}

#[test]
fn window_rule_never_drops_keep_range_or_tail_and_reloading_gives_same_blocks() {
    // Build a 24-page synthetic Claude history (well above MAX_LOADED_HISTORY_PAGES = 16).
    let full = synthetic_claude_history(1_200, 0);
    assert!(
        full.lines.len() > (MAX_LOADED_HISTORY_PAGES + 4) * CONVERSATION_HISTORY_PAGE_LINES,
        "fixture must span more than MAX_LOADED_HISTORY_PAGES pages"
    );

    let mut paged = build_paged_document(AgentKind::Claude, &full, CONVERSATION_HISTORY_PAGE_LINES);
    assert_eq!(
        paged.cross_edge_reparses(),
        0,
        "clean synthetic history must join with zero cross-edge reparses"
    );
    let initial_older_count = paged.older_page_count();
    assert!(initial_older_count > MAX_LOADED_HISTORY_PAGES);

    let original_pages: Vec<_> = paged.older_pages().iter().cloned().collect();
    let tail_range = paged.tail().expect("tail exists").range();

    // 1. Keep-range at the top: releases far pages on the NEWER non-tail side,
    //    never releases the top keep-range, never releases the tail!
    let top_keep = LineRange::new(0, original_pages[2].range().end_line);
    let released_top = paged.enforce_window(top_keep, MAX_LOADED_HISTORY_PAGES);
    assert_eq!(released_top.len(), initial_older_count - MAX_LOADED_HISTORY_PAGES);
    assert_eq!(paged.older_page_count(), MAX_LOADED_HISTORY_PAGES);
    assert_eq!(paged.tail().expect("tail kept").range(), tail_range);
    for kept_page in &original_pages[..3] {
        assert!(
            !released_top.contains(&kept_page.range()),
            "page overlapping keep_range must never be released"
        );
    }
    // The newest older pages (nearest to tail, farthest from top) were released.
    for released_range in &released_top {
        assert!(released_range.start_line >= original_pages[MAX_LOADED_HISTORY_PAGES].range().start_line);
    }

    // 2. Reload one released page from the same lines: exact same blocks and BlockIds!
    let reloaded_range = released_top[0];
    let start_rel = usize::try_from(reloaded_range.start_line).expect("start");
    let end_rel = usize::try_from(reloaded_range.end_line).expect("end");
    let reloaded = parse_older_history_page(
        AgentKind::Claude,
        &TerminalLines {
            base_line: reloaded_range.start_line,
            lines: full.lines[start_rel..end_rel].to_vec(),
        },
        full.lines.get(end_rel),
        reloaded_range.end_line,
    );
    let original_page = original_pages
        .iter()
        .find(|p| p.range() == reloaded_range)
        .expect("original page");
    assert_eq!(reloaded.blocks(), original_page.blocks());
    assert!(paged.insert_older_page(reloaded));
    assert!(paged.older_pages().iter().any(|p| p.range() == reloaded_range));

    // 3. Keep-range covering ALL pages + max_older_pages = 0: never drops any
    //    page inside keep_range and never drops tail!
    let all_keep = LineRange::new(0, tail_range.end_line);
    assert_eq!(paged.enforce_window(all_keep, 0), Vec::<LineRange>::new());
    assert!(paged.tail().is_some());

    // 4. Keep-range at tail with max_older_pages = 0: releases all older pages
    //    outside keep_range, still keeps tail!
    let tail_only_keep = tail_range;
    let released_all = paged.enforce_window(tail_only_keep, 0);
    assert_eq!(released_all.len(), MAX_LOADED_HISTORY_PAGES + 1);
    assert_eq!(paged.older_page_count(), 0);
    assert_eq!(paged.tail().expect("tail never released").range(), tail_range);

    // 5. Scrollback-cap eviction drops oldest lines without renumbering surviving BlockIds.
    let mut evict_doc = build_paged_document(AgentKind::Claude, &synthetic_claude_history(80, 100), 64);
    let cut_line = evict_doc.blocks_iter().nth(20).expect("20th block").id.line();
    let expected_surviving: Vec<Block> = evict_doc
        .blocks_iter()
        .filter(|b| b.id.line() >= cut_line)
        .cloned()
        .collect();
    assert!(evict_doc.evict_before_line(cut_line));
    let actual_surviving: Vec<Block> = evict_doc.blocks_iter().cloned().collect();
    assert_eq!(actual_surviving, expected_surviving);
    assert_eq!(
        evict_blocks_before(
            &build_paged_history(AgentKind::Claude, &synthetic_claude_history(80, 100), 64),
            cut_line
        )
        .expect("evicted")
        .blocks,
        expected_surviving
    );
}

#[test]
fn recorded_sessions_under_tests_fixtures_match_one_shot_across_page_sizes() {
    // Named recorded sessions under `crates/horizon-conversation/tests/fixtures/terminal/`:
    let recorded_sessions = [
        ("claude-long-33turns.txt", AgentKind::Claude),
        ("claude-long-60turns.txt", AgentKind::Claude),
        ("claude-after-clear.txt", AgentKind::Claude),
        ("claude-after-compact.txt", AgentKind::Claude),
        ("claude-scrollback-turn1.txt", AgentKind::Claude),
        ("claude-resize-r18-term-62.txt", AgentKind::Claude),
        ("claude-resize-r18-conv-120.txt", AgentKind::Claude),
        ("claude-resize-repaint-seam.txt", AgentKind::Claude),
        ("claude-model-confirmed.txt", AgentKind::Claude),
        ("c21-claude-wrapped-table.txt", AgentKind::Claude),
        ("codex-streaming-busy.txt", AgentKind::Codex),
        ("codex-stop-a-next.txt", AgentKind::Codex),
        ("codex-tool-rows.txt", AgentKind::Codex),
        ("c18-opencode-wide.txt", AgentKind::OpenCode),
    ];

    for (file, kind) in recorded_sessions {
        let input = load_terminal_lines(file, 0, None);
        let larger = input.lines.len() + 64;
        for &ps in &[1, 2, 7, 64, 512, larger] {
            assert_matches_one_shot(file, kind, &input, ps);
        }
    }

    // Exhaustive sweep over EVERY entry in `tests/fixtures/expected/manifest.json`.
    let manifest_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("expected")
        .join("manifest.json");
    let entries: Vec<ManifestEntry> =
        serde_json::from_str(&fs::read_to_string(&manifest_path).expect("read manifest.json"))
            .expect("parse manifest.json");
    let mut checked = 0usize;
    for entry in &entries {
        let Some(kind) = parse_agent_kind(&entry.agent_kind) else {
            continue;
        };
        checked += 1;
        let input = load_terminal_lines(&entry.file, entry.options.base_line_no, entry.options.view_state_cols);
        for &ps in &[1, 2, 7, 64, 512] {
            assert_matches_one_shot(&entry.file, kind, &input, ps);
        }
    }
    assert!(checked >= 150, "expected full manifest sweep, checked {checked}");
}

#[test]
fn sent_file_size_unit_fixtures_match_one_shot_across_page_sizes() {
    let lines = [
        "❯ Deliver two files",
        "● › [image] ~/work/out/tide-chart.png (328.8KB) › [file] ~/work/out/tide-report.pdf (887 bytes)",
        "  Both files are ready.",
        "",
        "❯ Deliver edge size units",
        "● › [file] ~/work/out/empty.txt (0 bytes)",
        "  › [file] ~/work/out/one.txt (1 byte)",
        "  › [file] ~/work/out/almost-k.bin (1023 bytes) › [file] ~/work/out/exact-k.bin (1024 bytes)",
        "  › [file] ~/work/out/half-k.bin (1.5 KB) › [file] ~/work/out/one-meg.bin (1 MB)",
        "  › [image] ~/work/out/my shot (1) øå.png (887 bytes)",
        "  › [file] ~/work/out/very/deeply/nested/directory/structure/for/testing/terminal/line/wrapping/long-report.pdf",
        "  (887 bytes)",
        "  Done.",
    ];
    let input = TerminalLines::from_raw_lines(0, lines);
    for &ps in &[1, 2, 7, 64, 512] {
        assert_matches_one_shot("sent_file_size_units", AgentKind::Claude, &input, ps);
    }
}

#[test]
fn styled_sent_file_and_collision_fixtures_match_one_shot_across_page_sizes() {
    let styled_lines = [
        "❯ Deliver styled OSC 8 file links",
        concat!(
            "● \x1b]8;;file:///home/demo/untrusted-a.bin\x07",
            "› [image] ~/work/out/tide-chart.png (328.8KB)\x1b]8;;\x07 ",
            "\x1b]8;;file:///home/demo/untrusted-b.bin\x07",
            "› [file] ~/work/out/tide-report.pdf (887 bytes)\x1b]8;;\x07",
        ),
        "",
        "❯ Deliver styled SGR colored wrapped markers with prose",
        concat!(
            "● \x1b[1mSummary:\x1b[0m ",
            "\x1b[36m› [image] ~/work/out/tide-colored.png (328.8KB)\x1b[0m ",
            "\x1b]8;;https://example.com/tides\x07details\x1b]8;;\x07",
        ),
        "  \x1b[36m› [image] ~/work/out/wrap-a.png (328.8KB) › [file]\x1b[0m",
        "  \x1b[36m~/work/out/wrap-b.pdf (1 byte)\x1b[0m",
        "  Done.",
        "",
        "❯ Negative containers must stay prose",
        "● Examples:",
        "  - › [file] ~/work/out/list-item.pdf (887 bytes)",
        "  ▎ › [file] ~/work/out/quoted.pdf (887 bytes)",
        "",
        "❯ Tool collision after earlier sent file",
        "● › [image] ~/work/out/shared-asset.png (328.8KB)",
        "",
        "❯ Read same asset in tool call",
        "● Read(~/work/out/shared-asset.png)",
        "  ⎿  Read ~/work/out/shared-asset.png (18 KB)",
        "● Done reading.",
    ];
    let input = TerminalLines::from_raw_lines(0, styled_lines);
    for &ps in &[1, 2, 3, 7, 16, 64, 512] {
        assert_matches_one_shot("styled_sent_file_and_collision", AgentKind::Claude, &input, ps);
    }

    // Also verify trimming Turn 4 (agent sent file) drops `shared-asset.png` from `agent_sent_files`
    // even though Turn 5 keeps a ToolRun `Node::Embed` for the same path.
    let page = parse_tail_history_page(AgentKind::Claude, &input);
    let last_person_line = page
        .blocks()
        .iter()
        .rev()
        .find(|b| matches!(b.body, horizon_conversation::BlockBody::Person(_)))
        .expect("last person turn")
        .id
        .line();
    let mut paged = PagedDocument::from_tail(page);
    assert!(paged.evict_before_line(last_person_line));
    let remaining_doc = paged.to_document();
    let tail_slice = slice_terminal_lines(
        &input,
        usize::try_from(last_person_line).expect("u64->usize"),
        input.lines.len(),
    );
    let expected_tail = build(AgentKind::Claude, &tail_slice, None);
    assert_eq!(remaining_doc.blocks, expected_tail.blocks);
    assert_eq!(
        remaining_doc.agent_sent_files, expected_tail.agent_sent_files,
        "evicting the sent-file turn must drop shared-asset.png even when a surviving ToolRun embeds it"
    );
    assert!(remaining_doc.agent_sent_files.is_empty());
}

fn assert_split_reparse_reason(kind: AgentKind, lines: &[TerminalLine], tail_start: usize, expected: ReparseReason) {
    let tail_page = parse_tail_history_page(
        kind,
        &TerminalLines {
            base_line: tail_start as u64,
            lines: lines[tail_start..].to_vec(),
        },
    );
    let join_line = first_turn_boundary_line(tail_page.document()).expect("tail person");
    let join_rel = usize::try_from(join_line).expect("join_rel");
    let older_page = parse_older_history_page(
        kind,
        &TerminalLines {
            base_line: 0,
            lines: lines[..join_rel].to_vec(),
        },
        lines.get(join_rel),
        join_line,
    );
    assert_eq!(check_page_join(&older_page, &tail_page, join_line), Err(expected));
}

#[test]
fn check_page_join_detects_each_reparse_hazard_class() {
    let short_claude = synthetic_claude_history(4, 0);
    let short_tail_start = short_claude.lines.len().saturating_sub(12);
    assert_split_reparse_reason(
        AgentKind::Claude,
        &short_claude.lines,
        short_tail_start,
        ReparseReason::TailLookbackOverlap,
    );

    let resize_fixture = load_terminal_lines("claude-resize-r18-term-62.txt", 0, None);
    let resize_tail_start = resize_fixture.lines.len() - CONVERSATION_HISTORY_PAGE_LINES;
    assert_split_reparse_reason(
        AgentKind::Claude,
        &resize_fixture.lines,
        resize_tail_start,
        ReparseReason::SessionBoundaryOrChrome,
    );

    let mut dup_raw = vec![
        "❯ Check station alpha".to_owned(),
        String::new(),
        "● Station alpha nominal.".to_owned(),
        String::new(),
    ];
    let dup_join_idx = dup_raw.len();
    dup_raw.extend([
        "❯ Check station alpha".to_owned(),
        String::new(),
        "● Station alpha nominal again.".to_owned(),
        String::new(),
    ]);
    for t in 0..25 {
        dup_raw.push(format!("❯ Follow-up {t}"));
        dup_raw.push(String::new());
        dup_raw.push(format!("● Reply {t}."));
        dup_raw.push(String::new());
    }
    let dup_input = TerminalLines::from_raw_lines(0, &dup_raw);
    assert_split_reparse_reason(
        AgentKind::Claude,
        &dup_input.lines,
        dup_join_idx,
        ReparseReason::RedrawDedupOverlap,
    );

    let mut wide_raw = vec![
        "❯ Turn 0 wide".to_owned(),
        String::new(),
        format!("● \x1b[32m{}\x1b[0m", "w".repeat(160)),
        String::new(),
    ];
    let wide_join_idx = wide_raw.len();
    for t in 1..25 {
        wide_raw.push(format!("❯ Turn {t}"));
        wide_raw.push(String::new());
        wide_raw.push("● Moderately long text line that approaches sixty characters here".to_owned());
        wide_raw.push("  \x1b[36mlet\x1b[39m \x1b[33mval\x1b[39m = 42;".to_owned());
        wide_raw.push(String::new());
    }
    let wide_input = TerminalLines::from_raw_lines(0, &wide_raw);
    assert_split_reparse_reason(
        AgentKind::Claude,
        &wide_input.lines,
        wide_join_idx,
        ReparseReason::LayoutCoupling,
    );

    let opencode = load_terminal_lines("c18-opencode-wide.txt", 0, None);
    let turn_chunk = &opencode.lines[1..12];
    let mut oc_lines = Vec::new();
    for _ in 0..10 {
        oc_lines.extend_from_slice(turn_chunk);
    }
    oc_lines.extend_from_slice(&opencode.lines);
    assert_split_reparse_reason(
        AgentKind::OpenCode,
        &oc_lines,
        turn_chunk.len(),
        ReparseReason::BoxedWindowContext,
    );
}

fn measure_single_page_join_us(
    tail_page: &horizon_conversation::HistoryPage,
    pre_parsed: &[horizon_conversation::HistoryPage],
    existing_pages: usize,
) -> (f64, usize) {
    let mut base_doc = PagedDocument::from_tail(tail_page.clone());
    for page in &pre_parsed[..existing_pages] {
        base_doc.insert_older_page(page.clone());
    }
    let existing_blocks = base_doc.total_block_count();
    let next_page = &pre_parsed[existing_pages];
    let rounds = 200u32;
    let round_count = usize::try_from(rounds).expect("u32 fits usize");
    let mut docs: Vec<PagedDocument> = Vec::with_capacity(round_count);
    let mut pages: Vec<_> = Vec::with_capacity(round_count);
    for _ in 0..round_count {
        let mut cloned = base_doc.clone();
        cloned.reserve_older_pages(1);
        docs.push(cloned);
        pages.push(next_page.clone());
    }
    let t0 = Instant::now();
    for (doc, page) in docs.iter_mut().zip(pages) {
        assert!(doc.insert_older_page(page));
    }
    let avg_us = t0.elapsed().as_secs_f64() * 1_000_000.0 / f64::from(rounds);
    (avg_us, existing_blocks)
}

#[test]
fn benchmark_parse_and_join_512_line_page_and_16_pages_and_prove_sublinear_join() {
    let full = synthetic_claude_history(4_200, 0);
    assert!(
        full.lines.len() >= 66 * CONVERSATION_HISTORY_PAGE_LINES,
        "need >= 66 pages for scaling proof, got {} lines",
        full.lines.len()
    );

    let total = full.lines.len();
    let tail_start = total - CONVERSATION_HISTORY_PAGE_LINES;
    let tail_page = parse_tail_history_page(
        AgentKind::Claude,
        &TerminalLines {
            base_line: tail_start as u64,
            lines: full.lines[tail_start..].to_vec(),
        },
    );
    let mut cursor =
        usize::try_from(first_turn_boundary_line(tail_page.document()).expect("tail person")).expect("u64");

    let mut page_slices: Vec<(usize, usize)> = Vec::new();
    while page_slices.len() < 64 && cursor > CONVERSATION_HISTORY_PAGE_LINES {
        let approx_start = cursor - CONVERSATION_HISTORY_PAGE_LINES;
        let aligned_start = (approx_start..cursor)
            .find(|&i| full.lines[i].text.starts_with("❯ "))
            .unwrap_or(approx_start);
        page_slices.push((aligned_start, cursor));
        cursor = aligned_start;
    }
    assert_eq!(page_slices.len(), 64);

    let (s0, e0) = page_slices[0];
    let single_input = TerminalLines {
        base_line: s0 as u64,
        lines: full.lines[s0..e0].to_vec(),
    };
    let t_one_start = Instant::now();
    for _ in 0..16 {
        let mut doc = PagedDocument::from_tail(tail_page.clone());
        let parsed = parse_older_history_page(AgentKind::Claude, &single_input, full.lines.get(e0), e0 as u64);
        assert!(doc.insert_older_page(parsed));
    }
    let one_page_parse_join_ms = t_one_start.elapsed().as_secs_f64() * 1_000.0 / 16.0;

    let t_16_start = Instant::now();
    let mut doc16 = PagedDocument::from_tail(tail_page.clone());
    for &(s, e) in &page_slices[..MAX_LOADED_HISTORY_PAGES] {
        let slice = TerminalLines {
            base_line: s as u64,
            lines: full.lines[s..e].to_vec(),
        };
        let parsed = parse_older_history_page(AgentKind::Claude, &slice, full.lines.get(e), e as u64);
        assert!(doc16.insert_older_page(parsed));
    }
    let sixteen_pages_parse_join_ms = t_16_start.elapsed().as_secs_f64() * 1_000.0;
    assert_eq!(doc16.older_page_count(), MAX_LOADED_HISTORY_PAGES);
    assert_strictly_ascending_unique_ids(&doc16.blocks_iter().cloned().collect::<Vec<_>>(), "bench_16_pages");

    let pre_parsed: Vec<_> = page_slices
        .iter()
        .map(|&(s, e)| {
            let slice = TerminalLines {
                base_line: s as u64,
                lines: full.lines[s..e].to_vec(),
            };
            parse_older_history_page(AgentKind::Claude, &slice, full.lines.get(e), e as u64)
        })
        .collect();

    let (join_one_us, blocks_one) = measure_single_page_join_us(&tail_page, &pre_parsed, 1);
    let (join_mid_us, blocks_mid) = measure_single_page_join_us(&tail_page, &pre_parsed, 15);
    let (join_many_us, blocks_many) = measure_single_page_join_us(&tail_page, &pre_parsed, 63);

    let mut doc63 = PagedDocument::from_tail(tail_page);
    for page in &pre_parsed[..63] {
        doc63.insert_older_page(page.clone());
    }
    let t_flat = Instant::now();
    for _ in 0..8 {
        let flat = doc63.to_document();
        assert_eq!(flat.blocks.len(), blocks_many);
    }
    let flatten_many_us = t_flat.elapsed().as_secs_f64() * 1_000_000.0 / 8.0;

    eprintln!(
        "PAGED BENCH: 1x512 parse+join = {one_page_parse_join_ms:.3} ms; 16x512 parse+join = {sixteen_pages_parse_join_ms:.3} ms ({} blocks)",
        doc16.total_block_count()
    );
    eprintln!(
        "PAGED JOIN SCALING (1 new page): into 1 page ({blocks_one} blocks) = {join_one_us:.3} us; into 15 pages ({blocks_mid} blocks) = {join_mid_us:.3} us; into 63 pages ({blocks_many} blocks) = {join_many_us:.3} us; whole-doc flatten 63 pages = {flatten_many_us:.3} us"
    );
    assert!(
        blocks_many > blocks_one * 20,
        "63 pages must hold >20x the blocks of 1 page"
    );
    assert!(
        join_many_us < 1_000.0 && join_many_us * 10.0 < flatten_many_us,
        "joining one page into 63 pages ({join_many_us:.3} us) must be >10x faster than whole-doc flatten ({flatten_many_us:.3} us)"
    );
}

#[test]
fn fuzz_arbitrary_lines_and_bytes_never_panic_and_respect_bounds() {
    // Deterministic seeded fuzzing over adversarial/random lines across all 7 AgentKinds.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
        fn pick(&mut self, n: usize) -> usize {
            usize::try_from(self.next() % (n as u64)).unwrap_or(0)
        }
    }

    let tokens = [
        "❯ ",
        "› ",
        "● ",
        "⏺ ",
        "• ",
        "  ⎿  ",
        "  └ ",
        "  ```rust",
        "  ```",
        "  ~~~",
        "  ┌──┬──┐",
        "  │a │b │",
        "  └──┴──┘",
        "  | a | b |",
        "  |---|---|",
        "─".repeat(40).leak(),
        " \x1b[38;5;209m▐▛███▛█\x1b[0m   Claude Code v2.1.99",
        " \x1b[38;5;209m▝▜█████▛\x1b[0m  Opus 5.5 · Claude Max",
        "\x1b[38;5;250m❯ /clear\x1b[0m",
        "\x1b[2m∷ \x1b[3mConversation compacted\x1b[0m",
        "✻ Worked for 3s · done 10:00",
        "  ? for shortcuts",
        "\x1b]8;;https://example.com/a\x1b\\link\x1b]8;;\x1b\\",
        "\x1b[31m\x00\u{202E}\u{200B}evil\x1b[0m",
        "● [Image] /home/demo/x.png (4 KB)",
        "  plain continuation text",
        "",
    ];

    let kinds = [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::OpenCode,
        AgentKind::Agy,
        AgentKind::KiloCode,
        AgentKind::Pi,
        AgentKind::Grok,
    ];
    let mut rng = Rng(0x5EED_CAFE_1234_ABCD);

    for trial in 0..40usize {
        let kind = kinds[trial % kinds.len()];
        let line_count = rng.pick(80);
        let mut lines = Vec::with_capacity(line_count);
        for _ in 0..line_count {
            let mut s = String::new();
            let parts = 1 + rng.pick(3);
            for _ in 0..parts {
                s.push_str(tokens[rng.pick(tokens.len())]);
            }
            // Occasionally inject raw random ASCII + Unicode bytes.
            if rng.pick(5) == 0 {
                let extra_len = rng.pick(32);
                for _ in 0..extra_len {
                    let b = (rng.next() % 128) as u8;
                    s.push(char::from(b));
                }
            }
            lines.push(TerminalLine::from_raw(&s));
        }

        let base_line = if trial % 7 == 0 {
            u64::MAX.saturating_sub(line_count as u64 + 5)
        } else {
            rng.next() % 10_000
        };
        let input = TerminalLines { base_line, lines };
        let page_size = [1, 2, 7, 19, 64, 512][trial % 6];
        let paged = build_paged_document(kind, &input, page_size);
        let doc = paged.to_document();
        assert_strictly_ascending_unique_ids(&doc.blocks, "fuzz_arbitrary");
        assert!(doc.validate().is_ok());

        // Oversized older page input (> MAX_HISTORY_PAGE_LINES) is clamped without panic.
        if trial == 0 {
            let oversized = TerminalLines {
                base_line: 0,
                lines: (0..(ReaderLimits::MAX_PARSED_LINES + 500))
                    .map(|i| TerminalLine::from_raw(&format!("❯ Prompt {i}")))
                    .collect(),
            };
            let clamped = parse_older_history_page(AgentKind::Claude, &oversized, None, 5_000);
            assert!(clamped.range().len() <= MAX_HISTORY_PAGE_LINES as u64);
            assert!(clamped.document().validate().is_ok());
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 32,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn prop_claude_paged_equals_one_shot_across_page_sizes(
        turns in 1usize..35,
        page_size in prop_oneof![
            Just(1usize),
            Just(2usize),
            Just(7usize),
            Just(64usize),
            Just(512usize),
            Just(4_096usize),
            3usize..180usize,
        ],
        base_line in 0u64..5_000u64,
    ) {
        let full = synthetic_claude_history(turns, base_line);
        let one_shot = build(AgentKind::Claude, &full, None);
        let paged = build_paged_history(AgentKind::Claude, &full, page_size);
        prop_assert_eq!(&paged.blocks, &one_shot.blocks);
        prop_assert_eq!(paged.has_conversation_form, one_shot.has_conversation_form);
        prop_assert_eq!(&paged.status, &one_shot.status);
        prop_assert_eq!(&paged.permission_prompt, &one_shot.permission_prompt);
        prop_assert_eq!(&paged.agent_sent_files, &one_shot.agent_sent_files);
        for pair in paged.blocks.windows(2) {
            prop_assert!(pair[0].id < pair[1].id);
        }
        prop_assert!(paged.validate().is_ok());
    }

    #[test]
    fn prop_codex_paged_equals_one_shot_across_page_sizes(
        turns in 1usize..35,
        page_size in prop_oneof![
            Just(1usize),
            Just(2usize),
            Just(7usize),
            Just(64usize),
            Just(512usize),
            Just(4_096usize),
            3usize..180usize,
        ],
        base_line in 0u64..5_000u64,
    ) {
        let full = synthetic_codex_history(turns, base_line);
        let one_shot = build(AgentKind::Codex, &full, None);
        let paged = build_paged_history(AgentKind::Codex, &full, page_size);
        prop_assert_eq!(&paged.blocks, &one_shot.blocks);
        prop_assert_eq!(paged.has_conversation_form, one_shot.has_conversation_form);
        prop_assert_eq!(&paged.status, &one_shot.status);
        prop_assert_eq!(&paged.permission_prompt, &one_shot.permission_prompt);
        prop_assert_eq!(&paged.agent_sent_files, &one_shot.agent_sent_files);
        for pair in paged.blocks.windows(2) {
            prop_assert!(pair[0].id < pair[1].id);
        }
        prop_assert!(paged.validate().is_ok());
    }

    #[test]
    fn prop_window_rule_invariants_hold_for_arbitrary_pages_and_keep_ranges(
        older_count in 0usize..40,
        has_tail in any::<bool>(),
        keep_start in 0u64..20_000,
        keep_len in 0u64..4_096,
        max_older_pages in 0usize..24,
    ) {
        let mut entries: Vec<PageWindowEntry> = (0..older_count)
            .map(|i| PageWindowEntry {
                range: LineRange::new((i as u64) * 512, ((i as u64) + 1) * 512),
                is_tail: false,
            })
            .collect();
        if has_tail {
            let tail_start = (older_count as u64) * 512;
            entries.push(PageWindowEntry {
                range: LineRange::new(tail_start, tail_start + 512),
                is_tail: true,
            });
        }
        let keep_range = LineRange::new(keep_start, keep_start.saturating_add(keep_len));
        let released = select_pages_to_release(&entries, keep_range, max_older_pages);

        // Sorted and unique indices in bounds.
        for pair in released.windows(2) {
            prop_assert!(pair[0] < pair[1]);
        }
        for &idx in &released {
            prop_assert!(idx < entries.len());
            prop_assert!(!entries[idx].is_tail, "tail must never be released");
            prop_assert!(
                !entries[idx].range.overlaps(keep_range),
                "page overlapping keep_range must never be released"
            );
        }

        let releasable_count = entries
            .iter()
            .filter(|e| !e.is_tail && !e.range.overlaps(keep_range))
            .count();
        let expected_releases = older_count.saturating_sub(max_older_pages).min(releasable_count);
        prop_assert_eq!(released.len(), expected_releases);
    }

    #[test]
    fn prop_fuzz_random_utf8_lines_never_panic(
        raw_lines in prop::collection::vec(".*", 0..32),
        kind_idx in 0usize..7,
        page_size in 1usize..64,
    ) {
        let kinds = [
            AgentKind::Claude,
            AgentKind::Codex,
            AgentKind::OpenCode,
            AgentKind::Agy,
            AgentKind::KiloCode,
            AgentKind::Pi,
            AgentKind::Grok,
        ];
        let kind = kinds[kind_idx];
        let input = TerminalLines::from_raw_lines(0, &raw_lines);
        let paged = build_paged_history(kind, &input, page_size);
        for pair in paged.blocks.windows(2) {
            prop_assert!(pair[0].id < pair[1].id);
        }
        prop_assert!(paged.validate().is_ok());
    }

    #[test]
    fn prop_claude_clear_at_every_distance_matches_one_shot_through_caller_sequence(
        placement_idx in 0usize..10,
        pre_turns in 2usize..12,
        pages_back in 2usize..6,
        second_pages_back in 0usize..3,
        page_size in 12usize..64,
        base_line in 0u64..5_000u64,
    ) {
        let placement = match placement_idx {
            0 => ClearPlacement::InsideTail,
            1 => ClearPlacement::AtPageEdge { banner_offset: 0 },
            2 => ClearPlacement::AtPageEdge { banner_offset: 1 },
            3 => ClearPlacement::AtPageEdge { banner_offset: 2 },
            4 => ClearPlacement::AtPageEdge { banner_offset: 3 },
            5 => ClearPlacement::OnePageBack,
            6 | 7 => ClearPlacement::SeveralPagesBack { pages_back },
            _ => ClearPlacement::TwoClears { second_pages_back },
        };
        let (full, latest_clear_rel) = build_claude_history_with_clear(placement, pre_turns, page_size, base_line);
        exercise_caller_paged_clear_sequence(
            &format!("prop_clear_{placement_idx}_ps{page_size}"),
            &full,
            page_size,
            latest_clear_rel,
        );
    }
}
