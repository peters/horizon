//! Differential proof and property tests for [`IncrementalDocumentBuilder`].
//!
//! Every test replays a transcript through [`IncrementalDocumentBuilder`] and
//! asserts exact [`ConversationDocument`] equality (`blocks`, `BlockId`, text,
//! order, `revision`, `status`, `permission_prompt`, `agent_sent_files`)
//! against [`horizon_conversation::build`] on the same prefix at every step.

#[path = "common/clear_mark.rs"]
mod clear_mark;

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

use clear_mark::{MARK, marked_lines};
use horizon_conversation::document::build;
use horizon_conversation::reader::{RawBlockContent, TerminalLine, TerminalLines, read};
use horizon_conversation::{
    AgentKind, ConversationDocument, IncrementalDocumentBuilder, InterruptMarkerKind, extract_agent_input_field,
    extract_interrupt_marker, extract_model_info,
};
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

struct XorShift64(u64);

impl XorShift64 {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn range_usize(&mut self, lo: usize, hi_incl: usize) -> usize {
        let span = (hi_incl - lo + 1) as u64;
        lo + usize::try_from(self.next_u64() % span).unwrap_or(0)
    }
}

fn fixtures_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures")
}

fn load_manifest() -> Vec<ManifestEntry> {
    let manifest_path = fixtures_root().join("expected").join("manifest.json");
    let manifest_text = fs::read_to_string(&manifest_path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", manifest_path.display()));
    serde_json::from_str(&manifest_text).expect("manifest.json must be valid JSON")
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

#[derive(Default)]
struct ReplayStats {
    steps: usize,
    incremental_hits: usize,
    fallbacks: usize,
}

fn replay_with_lengths(
    label: &str,
    kind: AgentKind,
    full_input: &TerminalLines,
    prefix_lengths: &[usize],
) -> ReplayStats {
    let mut inc = IncrementalDocumentBuilder::new(kind);
    let mut prev_full: Option<ConversationDocument> = None;
    let mut stats = ReplayStats::default();

    for (step, &len) in prefix_lengths.iter().enumerate() {
        let clamped = len.min(full_input.lines.len());
        let prefix = TerminalLines {
            base_line: full_input.base_line,
            lines: full_input.lines[..clamped].to_vec(),
        };
        let full = build(kind, &prefix, prev_full.as_ref());
        let full_model_info = extract_model_info(kind, &prefix);
        let full_interrupt_marker = extract_interrupt_marker(kind, &prefix);
        let full_input_field = extract_agent_input_field(kind, &prefix);
        let inc_doc = inc.build(&prefix).clone();
        let inc_model_info = extract_model_info(kind, &prefix);
        let inc_interrupt_marker = extract_interrupt_marker(kind, &prefix);
        let inc_input_field = extract_agent_input_field(kind, &prefix);
        assert_eq!(
            inc_doc,
            full,
            "{label} (kind={kind:?}) diverged at step {step} (prefix_len={clamped}/{})",
            full_input.lines.len(),
        );
        assert_eq!(
            inc_model_info,
            full_model_info,
            "{label} (kind={kind:?}) model_info diverged at step {step} (prefix_len={clamped}/{})",
            full_input.lines.len(),
        );
        assert_eq!(
            inc_interrupt_marker,
            full_interrupt_marker,
            "{label} (kind={kind:?}) interrupt_marker diverged at step {step} (prefix_len={clamped}/{})",
            full_input.lines.len(),
        );
        assert_eq!(
            inc_input_field,
            full_input_field,
            "{label} (kind={kind:?}) input_field diverged at step {step} (prefix_len={clamped}/{})",
            full_input.lines.len(),
        );
        if step > 0 {
            stats.steps += 1;
            if inc.last_was_incremental() {
                stats.incremental_hits += 1;
            } else {
                stats.fallbacks += 1;
            }
        }
        prev_full = Some(full);
    }
    stats
}

fn format_pct(num: usize, den: usize) -> String {
    let tenths = num.saturating_mul(1_000) / den.max(1);
    format!("{}.{}%", tenths / 10, tenths % 10)
}

#[test]
fn every_manifest_fixture_matches_full_build_line_by_line() {
    let entries = load_manifest();
    let mut total = ReplayStats::default();
    let mut multi_turn = ReplayStats::default();
    let mut tested_entries = 0usize;

    for entry in &entries {
        let Some(kind) = parse_agent_kind(&entry.agent_kind) else {
            continue;
        };
        tested_entries += 1;
        let input = load_terminal_lines(&entry.file, entry.options.base_line_no, entry.options.view_state_cols);
        let lengths: Vec<usize> = (1..=input.lines.len()).collect();
        let stats = replay_with_lengths(&entry.file, kind, &input, &lengths);
        total.steps += stats.steps;
        total.incremental_hits += stats.incremental_hits;
        total.fallbacks += stats.fallbacks;
        if input.lines.len() >= 100 {
            eprintln!(
                "  long fixture {} ({}, {} lines): steps={}, inc={}, fallbacks={} ({})",
                entry.file,
                entry.agent_kind,
                input.lines.len(),
                stats.steps,
                stats.incremental_hits,
                stats.fallbacks,
                format_pct(stats.fallbacks, stats.steps),
            );
            multi_turn.steps += stats.steps;
            multi_turn.incremental_hits += stats.incremental_hits;
            multi_turn.fallbacks += stats.fallbacks;
        }
    }

    assert!(tested_entries > 0, "expected manifest fixtures");
    eprintln!(
        "manifest line-by-line: fixtures={tested_entries}, steps={}, inc={}, fallbacks={} ({})",
        total.steps,
        total.incremental_hits,
        total.fallbacks,
        format_pct(total.fallbacks, total.steps),
    );
    if multi_turn.steps > 0 {
        eprintln!(
            "manifest long recordings (>=100 lines): steps={}, inc={}, fallbacks={} ({})",
            multi_turn.steps,
            multi_turn.incremental_hits,
            multi_turn.fallbacks,
            format_pct(multi_turn.fallbacks, multi_turn.steps),
        );
    }
}

#[test]
fn every_manifest_fixture_matches_full_build_random_chunks() {
    let entries = load_manifest();
    let mut rng = XorShift64(0xDEAD_BEEF_CAFE_BABE);
    let mut total_steps = 0usize;

    for entry in &entries {
        let Some(kind) = parse_agent_kind(&entry.agent_kind) else {
            continue;
        };
        let input = load_terminal_lines(&entry.file, entry.options.base_line_no, entry.options.view_state_cols);
        let n = input.lines.len();
        if n == 0 {
            continue;
        }
        for trial in 0..4usize {
            let mut lengths = Vec::new();
            let mut cursor = 0usize;
            while cursor < n {
                let step = rng.range_usize(1, 23);
                cursor = (cursor + step).min(n);
                lengths.push(cursor);
            }
            let label = format!("{}[trial={trial}]", entry.file);
            let stats = replay_with_lengths(&label, kind, &input, &lengths);
            total_steps += stats.steps;
        }
    }
    assert!(total_steps > 0);
}

fn claude_turn_lines(id: usize, prompt: &str, answer: &str, status: Option<&str>) -> Vec<String> {
    let mut lines = vec![
        format!("❯ {prompt}"),
        String::new(),
        format!("● {answer} (ref {id})"),
        String::new(),
        format!("● Bash(cargo test -p tide-pool -- t_{id})"),
        format!("  ⎿  \x1b[32mtest result: ok.\x1b[0m {id} passed"),
        String::new(),
    ];
    if let Some(st) = status {
        lines.push(format!("✻ {st}"));
        lines.push(String::new());
    }
    lines
}

#[test]
fn synthetic_claude_single_turn_redraw_matches_full_build() {
    let mut raw = Vec::new();
    for t in 0..6usize {
        raw.extend(claude_turn_lines(
            t,
            &format!("Check station {t}"),
            &format!("Verified station {t} readings."),
            None,
        ));
    }
    // Incomplete single-turn redraw: person + tool (no agent prose yet), then complete copy.
    raw.push("❯ Inspect buoy 99".to_owned());
    raw.push(String::new());
    raw.push("● Bash(cat buoy_99.txt)".to_owned());
    raw.push("  ⎿  ok".to_owned());
    raw.push(String::new());
    raw.push("❯ Inspect buoy 99".to_owned());
    raw.push(String::new());
    raw.push("● Bash(cat buoy_99.txt)".to_owned());
    raw.push("  ⎿  ok".to_owned());
    raw.push(String::new());
    raw.push("● Buoy 99 is nominal and reporting on schedule.".to_owned());
    raw.push(String::new());

    let input = TerminalLines::from_raw_lines(0, &raw);
    let lengths: Vec<usize> = (1..=input.lines.len()).collect();
    replay_with_lengths("single_turn_redraw", AgentKind::Claude, &input, &lengths);
}

#[test]
fn synthetic_claude_multi_turn_redraw_matches_full_build() {
    let mut raw = Vec::new();
    for t in 0..5usize {
        raw.extend(claude_turn_lines(
            t,
            &format!("Task {t}"),
            &format!("Completed task {t} cleanly."),
            None,
        ));
    }
    // Turns A and B with shared status, followed by redrawn A' and B'.
    raw.extend(claude_turn_lines(
        10,
        "Inspect tide gauge A",
        "Gauge A reads 1.42m at high water.",
        Some("Brewed for 4s · done 10:01:02"),
    ));
    raw.extend(claude_turn_lines(
        11,
        "Inspect tide gauge B",
        "Gauge B reads 0.88m at low water.",
        Some("Brewed for 5s · done 10:02:03"),
    ));
    // Redraw of A and B at the tail (A' B').
    raw.extend(claude_turn_lines(
        10,
        "Inspect tide gauge A",
        "Gauge A reads 1.42m at high water.",
        Some("Brewed for 4s · done 10:01:02"),
    ));
    raw.extend(claude_turn_lines(
        11,
        "Inspect tide gauge B",
        "Gauge B reads 0.88m at low water.",
        Some("Brewed for 5s · done 10:02:03"),
    ));

    let input = TerminalLines::from_raw_lines(0, &raw);
    let lengths: Vec<usize> = (1..=input.lines.len()).collect();
    replay_with_lengths("multi_turn_redraw", AgentKind::Claude, &input, &lengths);
}

#[test]
fn overlapping_redraw_windows_keep_the_newest_ids_and_genuinely_different_answers() {
    let mut lines = Vec::new();
    let mut starts = Vec::new();
    // Two independent redraws shift the turn indices. The last pair repeats
    // the same questions and status, but changes one answer.
    for (index, id) in [0, 1, 0, 1, 2, 3, 2, 3, 2, 3].into_iter().enumerate() {
        starts.push(lines.len() as u64);
        let answer = if index == 8 { "Water rising" } else { "Water steady" };
        lines.extend(claude_turn_lines(
            id,
            &format!("Inspect gauge {id}"),
            answer,
            Some("Brewed for 4s · done 10:01:02"),
        ));
    }
    let input = TerminalLines::from_raw_lines(0, &lines);
    let doc = read(AgentKind::Claude, &input);
    let surviving: Vec<_> = doc
        .blocks
        .iter()
        .filter(|b| matches!(b.content, RawBlockContent::Person { .. }))
        .map(|b| b.id)
        .collect();
    assert_eq!(surviving, [2, 3, 6, 7, 8, 9].map(|i| starts[i]));
    let changed_answers: Vec<_> = doc
        .blocks
        .iter()
        .filter_map(|block| match &block.content {
            RawBlockContent::Agent { paragraphs, .. }
                if paragraphs
                    .iter()
                    .any(|paragraph| paragraph.text.contains("Water rising")) =>
            {
                Some(block.id)
            }
            _ => None,
        })
        .collect();
    assert_eq!(changed_answers, [starts[8] + 2]);
    let lengths: Vec<_> = (1..=lines.len()).collect();
    replay_with_lengths("overlapping_redraws", AgentKind::Claude, &input, &lengths);
}

#[test]
fn repeated_questions_and_answers_without_a_redraw_signal_stay_visible() {
    let lines: Vec<_> = (0..10)
        .flat_map(|_| claude_turn_lines(1, "Inspect gauge", "Water steady", None))
        .collect();
    let input = TerminalLines::from_raw_lines(0, &lines);
    let doc = read(AgentKind::Claude, &input);
    let prompts = doc
        .blocks
        .iter()
        .filter(|b| matches!(b.content, RawBlockContent::Person { .. }))
        .count();
    let answers = doc
        .blocks
        .iter()
        .filter(|b| matches!(b.content, RawBlockContent::Agent { .. }))
        .count();
    assert_eq!((prompts, answers), (10, 10));
}

#[test]
fn synthetic_claude_redraw_split_across_chunks_and_after_middle_reuse() {
    let mut raw = Vec::new();
    for t in 0..14usize {
        raw.extend(claude_turn_lines(
            t,
            &format!("Check harbour sector {t}"),
            &format!("Harbour sector {t} checked and logged."),
            Some(&format!("Worked for {}s", t + 2)),
        ));
    }

    let mut inc = IncrementalDocumentBuilder::new(AgentKind::Claude);
    let mut prev_full: Option<ConversationDocument> = None;
    let mut reuse_count = 0usize;

    // Stream turns 0..14 one turn at a time so the middle is reused many times.
    let turn_stride = 9usize;
    for end in (turn_stride * 4..=raw.len()).step_by(3) {
        let prefix = TerminalLines::from_raw_lines(0, &raw[..end]);
        let full = build(AgentKind::Claude, &prefix, prev_full.as_ref());
        let inc_doc = inc.build(&prefix).clone();
        assert_eq!(inc_doc, full, "diverged during initial reuse buildup at len={end}");
        if inc.last_was_incremental() {
            reuse_count += 1;
        }
        prev_full = Some(full);
    }
    assert!(
        reuse_count >= 10,
        "expected middle to be reused several times before redraw, got {reuse_count}"
    );

    // Now append a multi-turn redraw of turns 12 and 13 split across small chunks.
    let mut redraw = Vec::new();
    redraw.extend(claude_turn_lines(
        12,
        "Check harbour sector 12",
        "Harbour sector 12 checked and logged.",
        Some("Worked for 14s"),
    ));
    redraw.extend(claude_turn_lines(
        13,
        "Check harbour sector 13",
        "Harbour sector 13 checked and logged.",
        Some("Worked for 15s"),
    ));
    redraw.extend(claude_turn_lines(
        14,
        "Check harbour sector 14",
        "Harbour sector 14 checked and logged.",
        Some("Worked for 16s"),
    ));

    for chunk in redraw.chunks(2) {
        raw.extend_from_slice(chunk);
        let prefix = TerminalLines::from_raw_lines(0, &raw);
        let full = build(AgentKind::Claude, &prefix, prev_full.as_ref());
        let inc_doc = inc.build(&prefix).clone();
        assert_eq!(
            inc_doc,
            full,
            "diverged during split redraw after middle reuse at len={}",
            raw.len()
        );
        prev_full = Some(full);
    }
}

#[test]
fn synthetic_claude_clear_and_compact_in_tail_match_full_build() {
    // 1. A clear keeps the earlier turns above its divider.
    let mut clear_raw = Vec::new();
    for t in 0..8usize {
        clear_raw.extend(claude_turn_lines(
            t,
            &format!("Pre-clear turn {t}"),
            &format!("Pre-clear answer {t}."),
            None,
        ));
    }
    clear_raw.push(MARK.to_owned());
    clear_raw.push(" \x1b[38;5;209m▐▛███▛█\x1b[0m   Claude Code v2.1.99".to_owned());
    clear_raw.push(" \x1b[38;5;209m▝▜█████▛\x1b[0m  Opus 5.5 · Claude Max".to_owned());
    clear_raw.push(String::new());
    clear_raw.extend(claude_turn_lines(
        20,
        "Fresh question after clear",
        "Fresh answer after clear.",
        None,
    ));

    let clear_input = marked_lines(0, &clear_raw);
    let clear_lengths: Vec<usize> = (1..=clear_input.lines.len()).collect();
    replay_with_lengths("clear_in_tail", AgentKind::Claude, &clear_input, &clear_lengths);

    // 2. `/compact` echo followed later by a `∷ Conversation compacted` divider.
    let mut compact_raw = Vec::new();
    for t in 0..8usize {
        compact_raw.extend(claude_turn_lines(
            t,
            &format!("Pre-compact turn {t}"),
            &format!("Pre-compact answer {t}."),
            None,
        ));
    }
    compact_raw.push("\x1b[38;5;250m❯ /compact\x1b[0m".to_owned());
    compact_raw.push("  \x1b[2m⎿  Compacted (ctrl+o to see full summary)\x1b[0m".to_owned());
    compact_raw.push(String::new());
    compact_raw.extend(claude_turn_lines(
        30,
        "Turn after compact echo",
        "Answer after compact echo.",
        None,
    ));
    compact_raw.push(" \x1b[38;5;209m▐▛███▛█\x1b[0m   Claude Code v2.1.99".to_owned());
    compact_raw.push(" \x1b[38;5;209m▝▜█████▛\x1b[0m  Opus 5.5 · Claude Max".to_owned());
    compact_raw.push(String::new());
    compact_raw.push("\x1b[2m∷ \x1b[3mConversation compacted\x1b[0m".to_owned());
    compact_raw.push("  \x1b[2mEarlier messages are saved in /home/demo/session.jsonl\x1b[0m".to_owned());
    compact_raw.push(String::new());
    compact_raw.extend(claude_turn_lines(
        31,
        "Turn after compacted divider",
        "Answer after compacted divider.",
        None,
    ));

    let compact_input = TerminalLines::from_raw_lines(0, &compact_raw);
    let compact_lengths: Vec<usize> = (1..=compact_input.lines.len()).collect();
    replay_with_lengths("compact_in_tail", AgentKind::Claude, &compact_input, &compact_lengths);
}

#[test]
fn synthetic_claude_clear_with_privacy_notice_and_unclosed_fence_matches_full_build() {
    // 1. Old turns with an unclosed fence, followed by a redrawn 3-row styled
    //    banner, unknown privacy notice, `/clear`, and fresh post-clear turns.
    let mut raw = Vec::new();
    for t in 0..6usize {
        raw.extend(claude_turn_lines(
            t,
            &format!("Old turn {t}"),
            &format!("Old answer {t}."),
            None,
        ));
    }
    raw.push("❯ Show truncated snippet".to_owned());
    raw.push("● Start of snippet:".to_owned());
    raw.push("  ```rust".to_owned());
    raw.push("  fn unclosed_old_fence() -> usize { 7 }".to_owned());
    raw.push(String::new());
    raw.push(
        "\x1b[38;2;215;119;87m ▐\x1b[48;2;0;0;0m▛███▛█\x1b[39m\x1b[49m   \x1b[1mClaude\x1b[0m \x1b[1mCode\x1b[0m \x1b[38;2;153;153;153mv2.1.340\x1b[39m"
            .to_owned(),
    );
    raw.push(
        "\x1b[38;2;215;119;87m▝▜\x1b[48;2;0;0;0m█████\x1b[49m█▀\x1b[39m  \x1b[38;2;153;153;153mHaiku 5.5 · Claude Ultra\x1b[39m"
            .to_owned(),
    );
    raw.push(
        "\x1b[38;2;215;119;87m ▝▝\x1b[39m   \x1b[38;2;215;119;87m▝▝\x1b[39m   \x1b[38;2;153;153;153m~/tide-pool\x1b[39m"
            .to_owned(),
    );
    raw.push(String::new());
    raw.push("  │ As we enter the new year, take a moment to review your privacy settings in Claude.".to_owned());
    raw.push("  │ You can update them anytime. https://claude.ai/settings/data-privacy-controls".to_owned());
    raw.push(String::new());
    raw.push("\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m/clear\x1b[39m".to_owned());
    raw.push(String::new());
    raw.extend(claude_turn_lines(
        20,
        "Fresh question after clear",
        "Fresh answer after clear.",
        None,
    ));

    let input = TerminalLines::from_raw_lines(0, &raw);
    let lengths: Vec<usize> = (1..=input.lines.len()).collect();
    replay_with_lengths(
        "clear_privacy_notice_unclosed_fence",
        AgentKind::Claude,
        &input,
        &lengths,
    );

    // 2. Quoted styled 3-row banner + `/clear` inside a CLOSED fence that
    //    closes after `/clear`: incremental streaming must match full build on
    //    every prefix including when the closing fence arrives.
    let mut quoted = Vec::new();
    for t in 0..5usize {
        quoted.extend(claude_turn_lines(
            t,
            &format!("Context turn {t}"),
            &format!("Context answer {t}."),
            None,
        ));
    }
    quoted.push("❯ Quote a styled banner inside a fence".to_owned());
    quoted.push("● Here is the fenced quote:".to_owned());
    quoted.push("  ```".to_owned());
    quoted.push(
        "\x1b[38;2;215;119;87m ▐\x1b[48;2;0;0;0m▛███▛█\x1b[39m\x1b[49m   \x1b[1mClaude\x1b[0m \x1b[1mCode\x1b[0m \x1b[38;2;153;153;153mv2.1.340\x1b[39m"
            .to_owned(),
    );
    quoted.push(
        "\x1b[38;2;215;119;87m▝▜\x1b[48;2;0;0;0m█████\x1b[49m█▀\x1b[39m  \x1b[38;2;153;153;153mHaiku 5.5 · Claude Ultra\x1b[39m"
            .to_owned(),
    );
    quoted.push(
        "\x1b[38;2;215;119;87m ▝▝\x1b[39m   \x1b[38;2;215;119;87m▝▝\x1b[39m   \x1b[38;2;153;153;153m~/tide-pool\x1b[39m"
            .to_owned(),
    );
    quoted.push(String::new());
    quoted.push("\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m/clear\x1b[39m".to_owned());
    quoted.push("  ```".to_owned());
    quoted.push(String::new());
    quoted.extend(claude_turn_lines(
        21,
        "Turn after closed fence",
        "Answer after closed fence.",
        None,
    ));

    let quoted_input = TerminalLines::from_raw_lines(0, &quoted);
    let quoted_lengths: Vec<usize> = (1..=quoted_input.lines.len()).collect();
    replay_with_lengths(
        "quoted_styled_banner_closed_fence",
        AgentKind::Claude,
        &quoted_input,
        &quoted_lengths,
    );
}

#[test]
fn synthetic_soft_wrap_and_fence_across_splice_match_full_build() {
    // 1. Soft-wrapped prose split across chunk boundaries (including ANSI width increase).
    let mut wrap_raw = Vec::new();
    for t in 0..8usize {
        wrap_raw.push(format!("❯ Question {t}"));
        wrap_raw.push(String::new());
        wrap_raw.push(format!(
            "● This is a long soft-wrapped paragraph for turn {t} that continues cleanly"
        ));
        wrap_raw.push("  across the terminal column boundary without any hard line break".to_owned());
        wrap_raw.push("  and finishes neatly with a sentence period.".to_owned());
        wrap_raw.push(String::new());
    }
    // Append a very wide line at the tail to test `mark_code` width interaction.
    wrap_raw.push("❯ Wide line check".to_owned());
    wrap_raw.push(String::new());
    wrap_raw.push(format!("● \x1b[32m{}\x1b[0m", "w".repeat(160)));
    wrap_raw.push("  \x1b[36mlet\x1b[0m \x1b[33mval\x1b[0m = 42;".to_owned());
    wrap_raw.push(String::new());

    let wrap_input = TerminalLines::from_raw_lines(0, &wrap_raw);
    let wrap_lengths: Vec<usize> = (1..=wrap_input.lines.len()).collect();
    replay_with_lengths("soft_wrap_boundary", AgentKind::Claude, &wrap_input, &wrap_lengths);

    // 2. Fence opened before and closed after the splice, containing marker-like lines.
    let mut fence_raw = Vec::new();
    for t in 0..6usize {
        fence_raw.extend(claude_turn_lines(t, &format!("Turn {t}"), &format!("Reply {t}."), None));
    }
    fence_raw.push("❯ Show fenced transcript example".to_owned());
    fence_raw.push(String::new());
    fence_raw.push("● Here is the snippet:".to_owned());
    fence_raw.push(String::new());
    fence_raw.push("  ```markdown".to_owned());
    for i in 0..24usize {
        fence_raw.push(format!("  line {i} inside open fence"));
    }
    fence_raw.push("  ❯ not a real user prompt inside fence".to_owned());
    fence_raw.push("  ● not a real agent turn inside fence".to_owned());
    fence_raw.push("  ```".to_owned());
    fence_raw.push(String::new());
    fence_raw.push("❯ After fence closed".to_owned());
    fence_raw.push(String::new());
    fence_raw.push("● Back to normal prose after the fence closed.".to_owned());

    let fence_input = TerminalLines::from_raw_lines(0, &fence_raw);
    let fence_lengths: Vec<usize> = (1..=fence_input.lines.len()).collect();
    replay_with_lengths("fence_across_splice", AgentKind::Claude, &fence_input, &fence_lengths);
}

#[test]
fn property_random_splits_across_synthetic_and_redraw_transcripts() {
    let mut rng = XorShift64(0x1234_5678_9ABC_DEF0);

    // Build a rich Claude transcript with turns, fences, tables, redraws, and /compact.
    let mut claude_lines: Vec<TerminalLine> = Vec::new();
    for t in 0..24usize {
        let mut s = String::new();
        let _ = write!(s, "❯ Prompt {t}");
        claude_lines.push(TerminalLine::from_raw(&s));
        claude_lines.push(TerminalLine::from_raw(""));
        claude_lines.push(TerminalLine::from_raw(&format!(
            "● Answer {t} with `inline_{t}` and **bold_{t}**."
        )));
        if t % 5 == 0 {
            claude_lines.push(TerminalLine::from_raw("  ```rust"));
            claude_lines.push(TerminalLine::from_raw(&format!("  fn f_{t}() -> usize {{ {t} }}")));
            claude_lines.push(TerminalLine::from_raw("  ```"));
        } else if t % 5 == 2 {
            claude_lines.push(TerminalLine::from_raw("  | ColA | ColB |"));
            claude_lines.push(TerminalLine::from_raw("  |------|------|"));
            claude_lines.push(TerminalLine::from_raw(&format!("  | {t} | ok |")));
        }
        claude_lines.push(TerminalLine::from_raw(""));
        if t == 11 {
            // Multi-turn redraw of turns 10 and 11.
            for r in 10..=11usize {
                claude_lines.push(TerminalLine::from_raw(&format!("❯ Prompt {r}")));
                claude_lines.push(TerminalLine::from_raw(""));
                claude_lines.push(TerminalLine::from_raw(&format!(
                    "● Answer {r} with `inline_{r}` and **bold_{r}**."
                )));
                claude_lines.push(TerminalLine::from_raw(""));
                claude_lines.push(TerminalLine::from_raw(&format!("✻ Worked for {}s", r + 1)));
                claude_lines.push(TerminalLine::from_raw(""));
            }
        }
    }
    let claude_input = TerminalLines {
        base_line: 100,
        lines: claude_lines,
    };

    // Build a Codex transcript with tool runs, prose, and status footers.
    let mut codex_lines: Vec<TerminalLine> = Vec::new();
    for t in 0..20usize {
        codex_lines.push(TerminalLine::from_raw(&format!("› Codex prompt {t}")));
        codex_lines.push(TerminalLine::from_raw(""));
        codex_lines.push(TerminalLine::from_raw(&format!("• Ran cargo check --p {t}")));
        codex_lines.push(TerminalLine::from_raw("  └ \x1b[32mok\x1b[0m"));
        codex_lines.push(TerminalLine::from_raw(""));
        codex_lines.push(TerminalLine::from_raw(&format!("• Codex reply {t} completed.")));
        codex_lines.push(TerminalLine::from_raw(""));
    }
    let codex_input = TerminalLines {
        base_line: 50,
        lines: codex_lines,
    };

    for (name, kind, input) in [
        ("prop_claude", AgentKind::Claude, &claude_input),
        ("prop_codex", AgentKind::Codex, &codex_input),
    ] {
        let n = input.lines.len();
        for trial in 0..32usize {
            let mut lengths = Vec::new();
            let mut cur = 0usize;
            while cur < n {
                cur = (cur + rng.range_usize(1, 19)).min(n);
                lengths.push(cur);
            }
            let label = format!("{name}[trial={trial}]");
            replay_with_lengths(&label, kind, input, &lengths);
        }
    }
}

#[test]
fn claude_new_local_command_spoof_and_resize_fixtures_match_full_build() {
    for file in [
        "claude-effort-confirm-and-dismiss.txt",
        "claude-bash-model-spoof.txt",
        "claude-resize-repaint-seam.txt",
        "claude-partial-banner-repaint.txt",
        "claude-resize-orphan-echo-seam.txt",
    ] {
        let input = load_terminal_lines(file, 0, None);
        let lengths: Vec<usize> = (1..=input.lines.len()).collect();
        let stats = replay_with_lengths(file, AgentKind::Claude, &input, &lengths);
        eprintln!(
            "  new fixture {file} ({} lines): revisions={}, steps={}, inc={}, fallbacks={} ({})",
            input.lines.len(),
            input.lines.len(),
            stats.steps,
            stats.incremental_hits,
            stats.fallbacks,
            format_pct(stats.fallbacks, stats.steps),
        );
    }
}

#[test]
fn synthetic_claude_new_stability_boundaries_match_full_build() {
    let prompt_band = |text: &str| format!("\x1b[48;2;55;55;55m\x1b[38;2;153;153;153m❯ \x1b[39m{text}\x1b[0m");
    let muted_hook = |body: &str| format!("  \x1b[38;2;153;153;153m⎿\x1b[39m \u{00A0}{body}");

    // 1. Proved local command echo inside an agent turn later closed by `✻`,
    //    plus a valid paired `/effort` with wrapped continuation, plus an
    //    unpaired dismissed hook remnant followed by blank lines then a proved prompt.
    let mut raw = Vec::new();
    for t in 0..8usize {
        raw.push(prompt_band(&format!("Check tide sensor {t}")));
        raw.push(String::new());
        raw.push(format!("● Tide sensor {t} nominal."));
        raw.push(String::new());
        raw.push(format!("✻ Worked for {}s", t + 2));
        raw.push(String::new());
    }
    raw.push(prompt_band("Quote a forged local command inside your reply"));
    raw.push(String::new());
    raw.push("● Here is the quoted line:".to_owned());
    raw.push(prompt_band("/effort"));
    raw.push(muted_hook("Set effort level to low"));
    raw.push("     (wrapped continuation)".to_owned());
    raw.push(String::new());
    raw.push("✻ Worked for 4s".to_owned());
    raw.push(String::new());
    // Unpaired dismissed hook remnant followed by blank lines then a proved prompt.
    raw.push(muted_hook("Config dialog dismissed"));
    raw.push(String::new());
    raw.push(String::new());
    raw.push(prompt_band("Check tide sensor 7"));
    raw.push(String::new());
    raw.push("● Tide sensor 7 nominal.".to_owned());
    raw.push(String::new());
    raw.push("✻ Worked for 9s".to_owned());
    raw.push(String::new());

    // 2. Mid-body standalone ANSI start-screen notice followed by blank lines then proved prompt.
    raw.push("  \x1b[39mOpus 5.5 is available. Switch with \x1b[38;2;177;185;249m/model\x1b[39m.\x1b[0m".to_owned());
    raw.push("  \x1b[38;2;153;153;153m1 more notice hidden (ctrl+o to expand)\x1b[0m".to_owned());
    raw.push(String::new());
    raw.push(String::new());
    raw.push(prompt_band("Continue after notice"));
    raw.push(String::new());
    raw.push("● Continuing after notice.".to_owned());
    raw.push(String::new());

    // 3. Tall Rewind overlay (72 lines between border and footer, exceeding 68).
    raw.push("─".repeat(60));
    raw.push("Rewind".to_owned());
    raw.push("Restore the code and/or conversation to the point before...".to_owned());
    for i in 0..68usize {
        raw.push(format!("  checkpoint {i}"));
    }
    raw.push("↑/↓ to navigate · Enter to continue · Esc to cancel".to_owned());

    let input = TerminalLines::from_raw_lines(0, &raw);
    let lengths: Vec<usize> = (1..=input.lines.len()).collect();
    replay_with_lengths("claude_new_stability_boundaries", AgentKind::Claude, &input, &lengths);
}

#[test]
fn claude_tall_input_box_at_tail_matches_full_build() {
    let mut lines: Vec<TerminalLine> = Vec::new();
    for t in 0..14usize {
        lines.push(TerminalLine::from_raw(&format!("❯ Turn {t} question for tide-pool")));
        lines.push(TerminalLine::from_raw(""));
        lines.push(TerminalLine::from_raw(&format!("● Turn {t} answer body.")));
        lines.push(TerminalLine::from_raw(""));
    }
    // Append a 40-line draft inside a bordered Claude Code input box (exceeds
    // the legacy 12-line scan window, exercises MAX_INPUT_BOX_SCAN_LINES = 64).
    lines.push(TerminalLine::from_raw(&"─".repeat(60)));
    lines.push(TerminalLine::from_raw("❯ Restored multi-line prompt line 0"));
    for i in 1..40usize {
        lines.push(TerminalLine::from_raw(&format!("  continued draft line {i}")));
    }
    lines.push(TerminalLine::from_raw(&"─".repeat(60)));
    lines.push(TerminalLine::from_raw("  ? for shortcuts"));

    let input = TerminalLines { base_line: 0, lines };
    let lengths: Vec<usize> = (1..=input.lines.len()).collect();
    replay_with_lengths("claude_tall_input_box", AgentKind::Claude, &input, &lengths);
}

#[test]
fn codex_interrupted_notice_in_tail_matches_full_build() {
    let mut lines: Vec<TerminalLine> = Vec::new();
    for t in 0..12usize {
        lines.push(TerminalLine::from_raw(&format!("› Codex prompt {t}")));
        lines.push(TerminalLine::from_raw(""));
        lines.push(TerminalLine::from_raw(&format!("• Codex reply {t} completed.")));
        lines.push(TerminalLine::from_raw(""));
    }
    lines.push(TerminalLine::from_raw("› Follow-up prompt interrupted by user"));
    lines.push(TerminalLine::from_raw(""));
    lines.push(TerminalLine::from_raw(
        "■ Conversation interrupted - tell the model what to do differently.",
    ));
    lines.push(TerminalLine::from_raw(""));
    lines.push(TerminalLine::from_raw("› Follow-up prompt interrupted by user"));
    lines.push(TerminalLine::from_raw(
        "  gpt-5.4 high · 95% left · /home/demo/tide-pool",
    ));

    let input = TerminalLines { base_line: 0, lines };
    let lengths: Vec<usize> = (1..=input.lines.len()).collect();
    let stats = replay_with_lengths("codex_interrupted_notice", AgentKind::Codex, &input, &lengths);
    assert!(
        stats.incremental_hits > 0,
        "expected incremental hits on Codex transcript with interrupted notice"
    );
}

#[test]
fn codex_wrapped_program_rows_in_tail_match_full_build() {
    let mut lines: Vec<TerminalLine> = Vec::new();
    for t in 0..12usize {
        lines.push(TerminalLine::from_raw(&format!("› Codex prompt {t}")));
        lines.push(TerminalLine::from_raw(""));
        lines.push(TerminalLine::from_raw(&format!("• Codex reply {t} completed.")));
        lines.push(TerminalLine::from_raw(""));
    }
    for row in [
        ">> Code review started: changes against the base",
        "branch of the tide table <<",
        "",
        "• The review found no fault.",
        "",
        "<< Code review finished >>",
        "",
        "› Follow-up prompt",
        "",
        "■ Conversation interrupted - tell the model what to do",
        "  differently. Something went wrong? Hit `/feedback` to",
        "  report the issue.",
        "",
        "› Next prompt",
        "",
        "• Codex reply to the next prompt.",
        "",
        "  gpt-5.4 high · 95% left · /home/demo/tide-pool",
    ] {
        lines.push(TerminalLine::from_raw(row));
    }

    let input = TerminalLines { base_line: 0, lines };
    let lengths: Vec<usize> = (1..=input.lines.len()).collect();
    let stats = replay_with_lengths("codex_wrapped_program_rows", AgentKind::Codex, &input, &lengths);
    assert!(
        stats.incremental_hits > 0,
        "expected incremental hits on a Codex transcript with wrapped program rows"
    );
}

#[test]
fn codex_restored_rows_in_tail_match_full_build() {
    let mut lines: Vec<TerminalLine> = Vec::new();
    for t in 0..12usize {
        lines.push(TerminalLine::from_raw(&format!("› Codex prompt {t}")));
        lines.push(TerminalLine::from_raw(""));
        lines.push(TerminalLine::from_raw(&format!("• Codex reply {t} completed.")));
        lines.push(TerminalLine::from_raw(""));
        lines.push(TerminalLine::from_raw(&format!(
            "\x1b[2m  Jun {} at 3:0{} PM\x1b[0m",
            t + 1,
            t % 10
        )));
        lines.push(TerminalLine::from_raw(""));
    }
    for row in [
        "› Make a plan for the orchard",
        "",
        "\x1b[2m• \x1b[0;1mProposed Plan\x1b[0m",
        "",
        "",
        "  \x1b[1m# Orchard\x1b[0m",
        "",
        "  \x1b[36m• \x1b[39mPick pears",
        "  \x1b[36m• \x1b[39mWash pears",
        "",
        "",
        "\x1b[2m• \x1b[0m<EXTERNAL SESSION IMPORTED>",
        "",
        "\x1b[2m  3:02 PM\x1b[0m",
        "",
        "› Next prompt",
        "",
        "• Codex reply to the next prompt.",
        "",
        "  gpt-5.4 high · 95% left · /home/demo/tide-pool",
    ] {
        lines.push(TerminalLine::from_raw(row));
    }

    let input = TerminalLines { base_line: 0, lines };
    let lengths: Vec<usize> = (1..=input.lines.len()).collect();
    let stats = replay_with_lengths("codex_restored_rows", AgentKind::Codex, &input, &lengths);
    assert!(
        stats.incremental_hits > 0,
        "expected incremental hits on a restored Codex transcript"
    );
}

#[test]
fn codex_tool_call_rows_in_tail_match_full_build() {
    let mut lines: Vec<TerminalLine> = Vec::new();
    for t in 0..12usize {
        lines.push(TerminalLine::from_raw(&format!("› Codex prompt {t}")));
        lines.push(TerminalLine::from_raw(""));
        lines.push(TerminalLine::from_raw(&format!("• Codex reply {t} completed.")));
        lines.push(TerminalLine::from_raw(""));
    }
    for row in [
        "› Change the tide table",
        "",
        "• Ran printf a",
        "  │ printf b",
        "  │ printf c",
        "  └ first",
        "    second",
        "",
        "\x1b[2m•\x1b[0m \x1b[1mSearched the web\x1b[0m for tide tables",
        "",
        "• Added demo.txt (+1 -0)",
        "    1 +Pear",
        "",
        "• Edited 2 files (+2 -1)",
        "  └ demo.txt (+1 -1)",
        "    1 -Pear",
        "    1 +Plum",
        "",
        "  └ notes.txt (+1 -0)",
        "    1 +Pear",
        "",
        "\x1b[2m• \x1b[0;1mCompleted \x1b[0;38;2;99;168;248m`/srv/tide/watch_plan`\x1b[0m",
        "",
        "\x1b[1;38;2;224;230;241m•\x1b[0m \x1b[1mRunning\x1b[0m tide load 'set -eu",
        "\x1b[2m  │ \x1b[0mpier=north",
        "",
        "\x1b[1;38;5;2m•\x1b[0m \x1b[1mCalled\x1b[0m",
        "\x1b[2m  └ \x1b[0;38;2;99;168;248mtide-\x1b[0m",
        "        \x1b[38;2;99;168;248mtools\x1b[0m.\x1b[38;2;99;168;248mlevel\x1b[0m(\x1b[2m{\"pier\":\x1b[0m",
        "        \x1b[2m\"north\"}\x1b[0m)",
        "    \x1b[2m{\"level\": 3}\x1b[0m",
        "    \x1b[2m+1 line\x1b[0m",
        "",
        "\x1b[1;38;5;2m•\x1b[0m \x1b[1mCalled\x1b[0m",
        "\x1b[2m  └ \x1b[0;38;2;99;168;248mtide\x1b[0m.\x1b[38;2;99;168;248mlist\x1b[0m(\x1b[2m{}\x1b[0m)",
        "",
        "    \x1b[2mnorth\x1b[0m",
        "",
        "\x1b[2m• \x1b[0;1mViewed image\x1b[0m",
        "  \x1b[2m\x1b]8;;file:///srv/pier.png\x1b\\pier.png\x1b]8;;\x1b\\\x1b[0m",
        "",
        "• The tide table has the new rows.",
        "",
        "  gpt-5.4 high · 95% left · /home/demo/tide-pool",
    ] {
        lines.push(TerminalLine::from_raw(row));
    }

    let input = TerminalLines { base_line: 0, lines };
    let lengths: Vec<usize> = (1..=input.lines.len()).collect();
    let stats = replay_with_lengths("codex_tool_call_rows", AgentKind::Codex, &input, &lengths);
    assert!(
        stats.incremental_hits > 0,
        "expected incremental hits on a Codex transcript with tool call rows"
    );
}

#[test]
fn codex_cut_prompt_at_the_first_row_matches_full_build() {
    const BAND: &str = "48;2;53;56;64";
    let band_row = |text: &str| TerminalLine::from_raw(&format!("\x1b[0;{BAND}m{text:120}\x1b[0m"));
    let mut lines: Vec<TerminalLine> = (0..40usize).map(|n| band_row(&format!("  sample-{n:03}"))).collect();
    lines.push(band_row(""));
    lines.push(TerminalLine::from_raw(""));
    lines.push(TerminalLine::from_raw("\x1b[2m• \x1b[0mDone"));
    lines.push(TerminalLine::from_raw(""));
    for t in 0..12usize {
        lines.push(band_row(""));
        lines.push(TerminalLine::from_raw(&format!(
            "\x1b[0;1;2;{BAND}m› \x1b[0;{BAND}m{:118}\x1b[0m",
            format!("Codex prompt {t}")
        )));
        lines.push(band_row(""));
        lines.push(TerminalLine::from_raw(""));
        lines.push(TerminalLine::from_raw(&format!(
            "\x1b[2m• \x1b[0mCodex reply {t} completed."
        )));
        lines.push(TerminalLine::from_raw(""));
    }
    lines.push(TerminalLine::from_raw(
        "  gpt-5.4 high · 95% left · /home/demo/tide-pool",
    ));

    let input = TerminalLines { base_line: 0, lines };
    let lengths: Vec<usize> = (1..=input.lines.len()).collect();
    let stats = replay_with_lengths("codex_cut_prompt", AgentKind::Codex, &input, &lengths);
    assert!(
        stats.incremental_hits > 0,
        "expected incremental hits below a cut Codex prompt"
    );
}

fn run_sliding_window_2000_lines(steps: usize) -> (usize, usize, Vec<f64>, Vec<f64>) {
    use horizon_conversation::reader::ReaderLimits;
    use std::time::Instant;

    let mut all_lines = Vec::new();
    for t in 0..180usize {
        all_lines.push(TerminalLine::from_raw(&format!("❯ Check module_{t:04} in tide-pool.")));
        all_lines.push(TerminalLine::from_raw(""));
        all_lines.push(TerminalLine::from_raw(&format!(
            "● Inspected **module_{t:04}** (`src/tide_{t:04}.rs`) and verified https://example.com/tides/{t}."
        )));
        all_lines.push(TerminalLine::from_raw(""));
        all_lines.push(TerminalLine::from_raw(&format!(
            "● Bash(cargo test -p tide-pool -- tide_{t:04})"
        )));
        all_lines.push(TerminalLine::from_raw(
            "  ⎿  \x1b[32mtest result: ok.\x1b[0m 12 passed; 0 failed",
        ));
        all_lines.push(TerminalLine::from_raw(""));
        if t % 2 == 0 {
            all_lines.push(TerminalLine::from_raw("● Patch:"));
            all_lines.push(TerminalLine::from_raw(""));
            all_lines.push(TerminalLine::from_raw("  ```rust"));
            all_lines.push(TerminalLine::from_raw(&format!(
                "  pub fn check_{t:04}(x: usize) -> usize {{ x + 1 }}"
            )));
            all_lines.push(TerminalLine::from_raw("  ```"));
            all_lines.push(TerminalLine::from_raw(""));
        } else {
            all_lines.push(TerminalLine::from_raw("● Table:"));
            all_lines.push(TerminalLine::from_raw(""));
            all_lines.push(TerminalLine::from_raw("  | Zone | Status |"));
            all_lines.push(TerminalLine::from_raw("  |------|--------|"));
            all_lines.push(TerminalLine::from_raw(&format!("  | Z-{t:04} | `ok` |")));
            all_lines.push(TerminalLine::from_raw(""));
        }
    }

    let base_end = ReaderLimits::MAX_PARSED_LINES;
    let initial = TerminalLines {
        base_line: 0,
        lines: all_lines[..base_end].to_vec(),
    };
    let mut inc = IncrementalDocumentBuilder::new(AgentKind::Claude);
    let doc0 = inc.build(&initial).clone();
    let block_count = doc0.blocks.len();

    let mut full_us = Vec::with_capacity(steps);
    let mut inc_us = Vec::with_capacity(steps);
    let mut inc_hits = 0usize;
    let mut prev_full = Some(doc0);

    for step in 0..steps {
        let line = if step % 8 == 0 {
            format!("❯ Follow-up question {step}")
        } else if step % 8 == 1 {
            format!("● Streaming answer {step} with `code_{step}`.")
        } else {
            format!("  Streaming detail line {step} for verification.")
        };
        all_lines.push(TerminalLine::from_raw(&line));
        let start = all_lines.len().saturating_sub(ReaderLimits::MAX_PARSED_LINES);
        let window = TerminalLines {
            base_line: start as u64,
            lines: all_lines[start..].to_vec(),
        };

        let t0 = Instant::now();
        let full = build(AgentKind::Claude, &window, prev_full.as_ref());
        full_us.push(t0.elapsed().as_secs_f64() * 1_000_000.0);

        let t1 = Instant::now();
        let inc_doc = inc.build(&window);
        inc_us.push(t1.elapsed().as_secs_f64() * 1_000_000.0);
        assert_eq!(inc_doc, &full);
        if inc.last_was_incremental() {
            inc_hits += 1;
        }
        prev_full = Some(full);
    }

    (block_count, inc_hits, full_us, inc_us)
}

#[test]
fn claude_interrupt_marker_rows_match_full_build_incrementally() {
    let border = "\x1b[38;2;136;136;136m────────────────────────────────────────\x1b[39m";
    let mut lines: Vec<String> = Vec::new();
    for t in 0..24usize {
        lines.push(format!("❯ Question {t} about tide-pool"));
        lines.push(String::new());
        lines.push(format!("● Answer {t} with details for tide-pool."));
        lines.push(String::new());
    }
    let mut steps: Vec<Vec<String>> = Vec::new();
    let push_with_box = |steps: &mut Vec<Vec<String>>, body: &[String]| {
        let mut frame = body.to_vec();
        frame.push(border.to_owned());
        frame.push("❯\u{00A0}".to_owned());
        frame.push(border.to_owned());
        steps.push(frame);
    };

    push_with_box(&mut steps, &lines);

    // 1. Stream interrupted marker at tail.
    lines.push("❯ Write an essay about tide-pool.".to_owned());
    lines.push(String::new());
    lines.push("● 1. Tide pools form in rocky hollows.".to_owned());
    lines.push(String::new());
    lines.push("\x1b[38;2;153;153;153m∷\x1b[39m \x1b[3m\x1b[38;2;153;153;153mInterrupted · What should Claude do instead?\x1b[0m".to_owned());
    lines.push(String::new());
    push_with_box(&mut steps, &lines);

    // 2. Tool interrupted marker at tail.
    lines.push("❯ Run sleep 15".to_owned());
    lines.push(String::new());
    lines.push("● Bash(sleep 15)".to_owned());
    lines.push("\x1b[38;2;153;153;153m  ⎿ \u{00A0}Interrupted · What should Claude do instead?\x1b[39m".to_owned());
    lines.push(String::new());
    push_with_box(&mut steps, &lines);

    // 3. Question declined marker at tail.
    lines.push("❯ Ask tide zone.".to_owned());
    lines.push(String::new());
    lines.push("\x1b[38;2;153;153;153m●\x1b[39m Declined to answer Claude's questions:".to_owned());
    lines.push("\x1b[38;2;153;153;153m  ⎿ \u{00A0}· Which tide zone? (High / Low)\x1b[39m".to_owned());
    lines.push(String::new());
    push_with_box(&mut steps, &lines);

    // 4. Subsequent normal reply clears the trailing interrupt marker.
    lines.push("❯ Continue with high tide.".to_owned());
    lines.push(String::new());
    lines.push("● Continuing with high tide notes.".to_owned());
    lines.push(String::new());
    push_with_box(&mut steps, &lines);

    let expected_kinds = [
        None,
        Some(InterruptMarkerKind::StreamInterrupted),
        Some(InterruptMarkerKind::ToolInterrupted),
        Some(InterruptMarkerKind::QuestionDeclined),
        None,
    ];

    let mut inc = IncrementalDocumentBuilder::new(AgentKind::Claude);
    let mut prev_full: Option<ConversationDocument> = None;
    let mut inc_hits = 0usize;

    for (idx, (frame, expected_kind)) in steps.iter().zip(expected_kinds).enumerate() {
        let refs: Vec<&str> = frame.iter().map(String::as_str).collect();
        let input = TerminalLines::from_raw_lines(0, refs);
        let full = build(AgentKind::Claude, &input, prev_full.as_ref());
        let inc_doc = inc.build(&input).clone();
        assert_eq!(inc_doc, full, "interrupt marker step {idx} diverged from full build");
        let marker = extract_interrupt_marker(AgentKind::Claude, &input);
        assert_eq!(
            marker.map(|m| m.kind),
            expected_kind,
            "unexpected interrupt marker at step {idx}"
        );
        if idx > 0 && inc.last_was_incremental() {
            inc_hits += 1;
        }
        prev_full = Some(full);
    }

    assert!(
        inc_hits >= 2,
        "expected incremental hits across interrupt marker turns, got {inc_hits}/4"
    );
}

#[test]
fn sliding_window_2000_lines_matches_full_build() {
    let (_block_count, inc_hits, _full_us, _inc_us) = run_sliding_window_2000_lines(16);
    assert!(
        inc_hits >= 10,
        "expected majority incremental hits on 2,000-line sliding window, got {inc_hits}/16"
    );
}

#[test]
fn claude_streaming_repaint_matches_full_build_and_preserves_block_ids() {
    let mut prefix: Vec<String> = Vec::new();
    for i in 1..=6 {
        prefix.push(format!("❯ Check tide-pool station {i}."));
        prefix.push(format!("● Station {i} telemetry is nominal."));
        prefix.push(String::new());
    }
    prefix.push("❯ Explain the harbor retry schedule.".to_owned());

    // Step 1: agent streams two bullets, two paragraphs, and a partial third paragraph.
    let mut step1 = prefix.clone();
    step1.extend([
        "● - First bullet about coastal sensors.".to_owned(),
        "  - Second bullet about calibration checks.".to_owned(),
        String::new(),
        "  First paragraph describing the rolling buffer.".to_owned(),
        String::new(),
        "  Second paragraph describing the retry interval.".to_owned(),
        String::new(),
        "  Third paragraph cut in the middle when Ink".to_owned(),
        "────────────────────────────────────────────────────────────".to_owned(),
        "❯ ".to_owned(),
        "────────────────────────────────────────────────────────────".to_owned(),
    ]);

    // Step 2: Ink repaints the active agent message in scrollback with the complete
    // third paragraph directly after the partial copy.
    let mut step2 = prefix.clone();
    step2.extend([
        "● - First bullet about coastal sensors.".to_owned(),
        "  - Second bullet about calibration checks.".to_owned(),
        String::new(),
        "  First paragraph describing the rolling buffer.".to_owned(),
        String::new(),
        "  Second paragraph describing the retry interval.".to_owned(),
        String::new(),
        "  Third paragraph cut in the middle when Ink".to_owned(),
        "● - First bullet about coastal sensors.".to_owned(),
        "  - Second bullet about calibration checks.".to_owned(),
        String::new(),
        "  First paragraph describing the rolling buffer.".to_owned(),
        String::new(),
        "  Second paragraph describing the retry interval.".to_owned(),
        String::new(),
        "  Third paragraph cut in the middle when Ink repaints the viewport cleanly.".to_owned(),
        "────────────────────────────────────────────────────────────".to_owned(),
        "❯ ".to_owned(),
        "────────────────────────────────────────────────────────────".to_owned(),
    ]);

    // Step 3: force a full-build fallback by introducing a long line that shifts max_line_width,
    // and assert earlier turn BlockIds remain identical across incremental hit and fallback.
    let mut step3 = step2.clone();
    step3.insert(step3.len() - 3, format!("  {}", "w".repeat(140)));

    let mut inc = IncrementalDocumentBuilder::new(AgentKind::Claude);
    let mut prev_full: Option<ConversationDocument> = None;
    let mut stable_prefix_ids: Option<Vec<_>> = None;

    for (idx, frame) in [&step1, &step2, &step3].iter().enumerate() {
        let refs: Vec<&str> = frame.iter().map(String::as_str).collect();
        let input = TerminalLines::from_raw_lines(0, refs);
        let full = build(AgentKind::Claude, &input, prev_full.as_ref());
        let inc_doc = inc.build(&input).clone();
        assert_eq!(
            inc_doc, full,
            "streaming repaint step {idx} must match full build bit-for-bit"
        );
        let first_ten_ids: Vec<_> = inc_doc.blocks.iter().take(10).map(|b| b.id).collect();
        if let Some(expected_ids) = &stable_prefix_ids {
            assert_eq!(
                &first_ten_ids, expected_ids,
                "earlier BlockIds must stay stable across incremental/full build at step {idx}"
            );
        } else {
            stable_prefix_ids = Some(first_ten_ids);
        }
        prev_full = Some(full);
    }
}

#[test]
#[ignore = "manual 100-step latency profiling variant of sliding_window_2000_lines_matches_full_build"]
fn bench_streaming_2000_lines_p50_p95() {
    let (block_count, inc_hits, mut full_us, mut inc_us) = run_sliding_window_2000_lines(100);
    full_us.sort_by(f64::total_cmp);
    inc_us.sort_by(f64::total_cmp);
    let pct = |v: &[f64], p: usize| v[(v.len() * p / 100).min(v.len() - 1)];
    eprintln!(
        "2000-line streaming ({block_count} blocks, 100 steps): inc_hits={inc_hits}/100, full p50={:.1}us p95={:.1}us, inc p50={:.1}us p95={:.1}us",
        pct(&full_us, 50),
        pct(&full_us, 95),
        pct(&inc_us, 50),
        pct(&inc_us, 95),
    );
}
