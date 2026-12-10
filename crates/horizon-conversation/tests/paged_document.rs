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
}
