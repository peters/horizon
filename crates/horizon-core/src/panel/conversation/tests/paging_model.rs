//! Deterministic model tests, exhaustive `/clear` placement tests, and
//! recorded-fixture page-by-page replay tests for `ConversationSource` paging.
//! Zero sleeps: all tests use stepped `Instant` clocks and condvar settlement.

use std::collections::HashMap;
use std::fs;
use std::time::{Duration, Instant};

use horizon_conversation::reader::{ReaderLimits, TerminalLines};
use horizon_conversation::{AgentKind, ConversationDocument, LineRange, document};

use super::super::{
    ConversationSource, ConversationWorker, HistoryGenerationChangeReason, HistoryViewKey, PageRequestStatus,
    conversation_lock_row_budget,
};
use super::paging::{
    assert_contiguous_matches_one_shot, extract_full_terminal_lines_oracle, feed_synthetic_claude_turns,
    push_claude_turn_lines, settle, step_update_and_settle,
};
use super::{ManifestEntry, conversation_fixtures_root, feed_lines, make_mirror_terminal, parse_manifest_agent_kind};
use crate::panel::{PANEL_SCROLLBACK_LIMIT, PanelId, PanelKind};
use crate::terminal::Terminal;

struct Rng64(u64);

impl Rng64 {
    const fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0
    }

    fn range(&mut self, upper: usize) -> usize {
        if upper == 0 {
            return 0;
        }
        usize::try_from(self.next_u64() % (upper as u64)).unwrap_or(0)
    }
}

fn feed_diverse_turn(terminal: &Terminal, kind: AgentKind, turn_idx: usize, variant: usize) {
    let mut raw = Vec::new();
    match kind {
        AgentKind::Claude => match variant % 5 {
            0 => {
                raw.push(format!("❯ Check tide-pool station {turn_idx:04}"));
                raw.push(String::new());
                raw.push(format!("● Station {turn_idx:04} pressure nominal."));
                raw.push(String::new());
            }
            1 => {
                raw.push(format!("❯ Inspect code block {turn_idx:04}"));
                raw.push(String::new());
                raw.push(format!("● Snippet {turn_idx:04}:"));
                raw.push("  ```rust".to_owned());
                raw.push(format!("  pub fn gauge_{turn_idx:04}(v: u32) -> u32 {{ v + 1 }}"));
                raw.push("  ```".to_owned());
                raw.push(String::new());
            }
            2 => {
                raw.push(format!("❯ Show table {turn_idx:04}"));
                raw.push(String::new());
                raw.push("● Readings:".to_owned());
                raw.push("  ┌──────┬────────┐".to_owned());
                raw.push("  │ Zone │ Status │".to_owned());
                raw.push("  ├──────┼────────┤".to_owned());
                raw.push(format!("  │ Z-{turn_idx:02} │ ok     │"));
                raw.push("  └──────┴────────┘".to_owned());
                raw.push(String::new());
            }
            3 => {
                raw.push(format!("❯ Run check {turn_idx:04}"));
                raw.push(String::new());
                raw.push(format!("● Bash(cargo test -p tide-pool -- t_{turn_idx:04})"));
                raw.push("  ⎿  \x1b[32mtest result: ok.\x1b[0m 4 passed; 0 failed".to_owned());
                raw.push(String::new());
            }
            _ => {
                let wide = "tide-pool-swell-".repeat(9);
                raw.push(format!("❯ Wide wrap {turn_idx:04} {wide}"));
                raw.push(String::new());
                raw.push(format!("● Wrapped answer {turn_idx:04} {wide}"));
                raw.push(String::new());
            }
        },
        AgentKind::Codex => match variant % 3 {
            0 => {
                raw.push(format!("› Inspect tide-pool parcel {turn_idx:04}"));
                raw.push(String::new());
                raw.push(format!("• Parcel {turn_idx:04} verified."));
                raw.push(String::new());
            }
            1 => {
                raw.push(format!("› Quote fence {turn_idx:04}"));
                raw.push(String::new());
                raw.push(format!("• Snippet {turn_idx:04}:"));
                raw.push("  ```markdown".to_owned());
                raw.push("  line a".to_owned());
                raw.push("› fake prompt inside fence".to_owned());
                raw.push("  ```".to_owned());
                raw.push(String::new());
            }
            _ => {
                raw.push(format!("› Run tool {turn_idx:04}"));
                raw.push(String::new());
                raw.push(format!("• Ran cargo test -p tide-pool -- p_{turn_idx:04}"));
                raw.push("  └ \x1b[32m4 passed\x1b[0m, 0 failed".to_owned());
                raw.push(String::new());
            }
        },
        _ => unreachable!("model test uses Claude and Codex"),
    }

    if terminal.content_generation() > 0 {
        terminal.feed_test_bytes(b"\r\n");
    }
    let refs: Vec<&str> = raw.iter().map(String::as_str).collect();
    feed_lines(terminal, &refs);
}

fn feed_clear_banner(terminal: &Terminal, kind: AgentKind) {
    if terminal.content_generation() > 0 {
        terminal.feed_test_bytes(b"\r\n");
    }
    match kind {
        AgentKind::Claude => {
            feed_lines(
                terminal,
                &[
                    " \x1b[38;5;209m▐▛███▛█\x1b[0m   Claude Code v2.1.99",
                    " \x1b[38;5;209m▝▜█████▛\x1b[0m  Opus 5.5 · Claude Max",
                    "",
                    "\x1b[38;5;250m❯ /clear\x1b[0m",
                    "",
                ],
            );
        }
        AgentKind::Codex => {
            feed_lines(terminal, &["› /clear", "", "• Context cleared.", ""]);
        }
        _ => unreachable!(),
    }
}

struct ModelOracleState {
    kind: AgentKind,
    max_older_pages: usize,
    seen_keys: HashMap<HistoryViewKey, ConversationDocument>,
    last_history_gen: u64,
}

impl ModelOracleState {
    fn new(kind: AgentKind, max_older_pages: usize) -> Self {
        Self {
            kind,
            max_older_pages,
            seen_keys: HashMap::new(),
            last_history_gen: 0,
        }
    }

    fn assert_invariants(&mut self, label: &str, cols: u16, terminal: &Terminal, source: &ConversationSource) {
        let budget = conversation_lock_row_budget(usize::from(cols));
        assert!(
            source.last_tail_lock_rows_read() <= budget,
            "{label}: tail lock rows {} > budget {budget}",
            source.last_tail_lock_rows_read()
        );
        assert!(
            source.last_page_lock_rows_read() <= budget,
            "{label}: page lock rows {} > budget {budget}",
            source.last_page_lock_rows_read()
        );
        assert!(
            source.older_page_count() <= self.max_older_pages,
            "{label}: older_page_count {} > max {}",
            source.older_page_count(),
            self.max_older_pages
        );

        let key = source.history_view_key();
        assert!(
            key.history_generation >= self.last_history_gen,
            "{label}: history_generation regressed from {} to {}",
            self.last_history_gen,
            key.history_generation
        );
        self.last_history_gen = key.history_generation;

        let Some(view) = source.history_view() else {
            return;
        };
        assert_eq!(view.key, key, "{label}: history_view().key != history_view_key()");
        assert_eq!(
            view.document.revision, view.key.tail_revision,
            "{label}: I3 violated: document.revision {} != key.tail_revision {}",
            view.document.revision, view.key.tail_revision
        );

        if let Some(prev_doc) = self.seen_keys.get(&view.key) {
            assert_eq!(
                prev_doc,
                view.document.as_ref(),
                "{label}: I3 violated: same HistoryViewKey {:?} returned a different document!",
                view.key
            );
        } else {
            self.seen_keys.insert(view.key, (*view.document).clone());
        }

        assert_contiguous_matches_one_shot(label, self.kind, terminal, source);
        assert_eq!(view.document.validate(), Ok(()), "{label}: validate() failed");
        if let Some(cur) = source.current() {
            assert_eq!(cur.revision, view.key.tail_revision, "{label}: tail revision mismatch");
        }
    }
}

fn run_random_interleaving_seed(worker: &ConversationWorker, panel_kind: PanelKind, agent_kind: AgentKind, seed: u64) {
    let mut rng = Rng64::new(seed);
    let mut rows = 32u16;
    let mut cols = 100u16;
    let max_older_pages = 4usize;
    let mut terminal = make_mirror_terminal(rows, cols, 220);
    let mut source = ConversationSource::new(PanelId(seed & 0xFFFF), panel_kind);
    source.set_test_paging_limits(36, 16, max_older_pages);
    let mut clock = Instant::now();
    let mut turn_idx = 0usize;
    let mut oracle = ModelOracleState::new(agent_kind, max_older_pages);

    for _ in 0..18 {
        let v = rng.range(5);
        feed_diverse_turn(&terminal, agent_kind, turn_idx, v);
        turn_idx += 1;
    }
    step_update_and_settle(&mut source, &terminal, worker, &mut clock);
    oracle.assert_invariants(&format!("{agent_kind:?}/seed={seed:x}/init"), cols, &terminal, &source);

    for step in 0..160usize {
        let action = rng.range(100);
        let step_label = format!("{agent_kind:?}/seed={seed:x}/step={step}/act={action}");
        match action {
            0..=27 => {
                for _ in 0..=rng.range(3) {
                    let v = rng.range(5);
                    feed_diverse_turn(&terminal, agent_kind, turn_idx, v);
                    turn_idx += 1;
                }
                step_update_and_settle(&mut source, &terminal, worker, &mut clock);
            }
            28..=52 => {
                if source.request_older_page(&terminal, worker) == PageRequestStatus::Scheduled {
                    settle(&mut source, worker);
                }
            }
            53..=66 => {
                let live_end = source.loaded_page_ranges().last().map_or(0, |r| r.end_line);
                if live_end > 0 {
                    let target = rng.next_u64() % live_end;
                    if source.request_page_containing(target, &terminal, worker) == PageRequestStatus::Scheduled {
                        settle(&mut source, worker);
                    }
                }
            }
            67..=78 => {
                let ranges = source.loaded_page_ranges();
                if !ranges.is_empty() {
                    let pick = rng.range(ranges.len() + 1);
                    let keep = if pick < ranges.len() {
                        ranges[pick]
                    } else {
                        let last = ranges[ranges.len() - 1];
                        LineRange::new(last.start_line, last.end_line)
                    };
                    if source.release_outside(keep, worker) {
                        settle(&mut source, worker);
                    }
                }
            }
            79..=84 => {
                feed_clear_banner(&terminal, agent_kind);
                for _ in 0..=rng.range(4) {
                    let v = rng.range(5);
                    feed_diverse_turn(&terminal, agent_kind, turn_idx, v);
                    turn_idx += 1;
                }
                step_update_and_settle(&mut source, &terminal, worker, &mut clock);
            }
            85..=90 => {
                let row_choices = [22u16, 30, 40, 48];
                rows = row_choices[rng.range(row_choices.len())];
                terminal.resize_test_grid(rows, cols);
                step_update_and_settle(&mut source, &terminal, worker, &mut clock);
            }
            91..=95 => {
                let col_choices = [76u16, 92, 108, 120];
                let prev_cols = cols;
                cols = col_choices[rng.range(col_choices.len())];
                terminal.resize_test_grid(rows, cols);
                step_update_and_settle(&mut source, &terminal, worker, &mut clock);
                if cols != prev_cols {
                    assert_eq!(
                        source.older_page_count(),
                        0,
                        "{step_label}: width change must drop pages"
                    );
                }
            }
            _ => {
                for _ in 0..14 {
                    let v = rng.range(5);
                    feed_diverse_turn(&terminal, agent_kind, turn_idx, v);
                    turn_idx += 1;
                }
                step_update_and_settle(&mut source, &terminal, worker, &mut clock);
            }
        }
        oracle.assert_invariants(&step_label, cols, &terminal, &source);
    }
}

#[test]
fn model_random_interleavings_preserve_i1_i3_i5_and_lock_budget() {
    let worker = ConversationWorker::new();
    for (panel_kind, agent_kind, seeds) in [
        (
            PanelKind::Claude,
            AgentKind::Claude,
            &[0xC1A0_0001u64, 0xC1A0_0002, 0xC1A0_0003][..],
        ),
        (PanelKind::Codex, AgentKind::Codex, &[0xC0DE_0001u64, 0xC0DE_0002][..]),
    ] {
        for &seed in seeds {
            run_random_interleaving_seed(&worker, panel_kind, agent_kind, seed);
        }
    }
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

fn assert_has_turns(source: &ConversationSource, tags: &[&str], label: &str) {
    let view = source.history_view().expect("history view");
    for tag in tags {
        assert!(
            view.document
                .blocks
                .iter()
                .any(|block| format!("{:?}", block.body).contains(tag)),
            "{label}: {tag} is missing"
        );
    }
}

fn clear_line_count(source: &ConversationSource) -> usize {
    let view = source.history_view().expect("history view");
    view.document
        .blocks
        .iter()
        .filter(|block| block.is_clear_divider())
        .count()
}

fn check_single_clear_distance(worker: &ConversationWorker, post_lines_target: usize) {
    let terminal = make_mirror_terminal(24, 100, 1024);
    let mut source = ConversationSource::new(PanelId(900 + post_lines_target as u64), PanelKind::Claude);
    source.set_test_paging_limits(28, 14, 16);
    let mut clock = Instant::now();

    let mut raw = Vec::new();
    for i in 0..10 {
        push_claude_turn_lines(&mut raw, "pre", i);
    }
    raw.push(" \x1b[38;5;209m▐▛███▛█\x1b[0m   Claude Code v2.1.99".to_owned());
    raw.push(" \x1b[38;5;209m▝▜█████▛\x1b[0m  Opus 5.5 · Claude Max".to_owned());
    raw.push(String::new());
    raw.push("\x1b[38;5;250m❯ /clear\x1b[0m".to_owned());
    raw.push(String::new());

    let after_clear_start = raw.len();
    let mut turn = 0usize;
    while raw.len() - after_clear_start + 4 <= post_lines_target {
        push_claude_turn_lines(&mut raw, "post", turn);
        turn += 1;
    }
    while raw.len() - after_clear_start < post_lines_target {
        raw.push(String::new());
    }

    let refs: Vec<&str> = raw.iter().map(String::as_str).collect();
    feed_lines(&terminal, &refs);
    step_update_and_settle(&mut source, &terminal, worker, &mut clock);

    let label = format!("clear_dist={post_lines_target}");
    assert_contiguous_matches_one_shot(&format!("{label}/initial"), AgentKind::Claude, &terminal, &source);

    let mut steps = 0usize;
    while source.has_more_history_above() {
        assert_eq!(
            source.request_older_page(&terminal, worker),
            PageRequestStatus::Scheduled
        );
        settle(&mut source, worker);
        steps += 1;
        assert!(steps <= 20, "{label}: paging across the clear did not terminate");
        assert_contiguous_matches_one_shot(&format!("{label}/load_{steps}"), AgentKind::Claude, &terminal, &source);
    }

    assert_has_turns(&source, &["pre turn 0000", "pre turn 0009"], &label);
    assert_eq!(clear_line_count(&source), 1, "{label}");

    feed_synthetic_claude_turns(&terminal, "stream", 0, 3);
    step_update_and_settle(&mut source, &terminal, worker, &mut clock);
    assert_contiguous_matches_one_shot(&format!("{label}/after_stream"), AgentKind::Claude, &terminal, &source);

    if source.older_page_count() >= 1 {
        let tail_range = source.loaded_page_ranges().last().copied().expect("tail range");
        assert!(source.release_outside(tail_range, worker));
        settle(&mut source, worker);
        assert_contiguous_matches_one_shot(&format!("{label}/after_release"), AgentKind::Claude, &terminal, &source);

        let mut reload_steps = 0usize;
        while source.has_more_history_above() {
            assert_eq!(
                source.request_older_page(&terminal, worker),
                PageRequestStatus::Scheduled
            );
            settle(&mut source, worker);
            reload_steps += 1;
            assert!(reload_steps <= 20);
            assert_contiguous_matches_one_shot(
                &format!("{label}/reload_{reload_steps}"),
                AgentKind::Claude,
                &terminal,
                &source,
            );
        }
        assert_has_turns(&source, &["pre turn 0000", "pre turn 0009"], &label);
        assert_eq!(clear_line_count(&source), 1, "{label}/reload");
    }
}

#[test]
fn clear_at_every_distance_from_tail_matches_one_shot_and_loads_the_older_turns() {
    let worker = ConversationWorker::new();
    for post_lines_target in 4..=76usize {
        check_single_clear_distance(&worker, post_lines_target);
    }

    for second_post_turns in [1usize, 4, 10] {
        let terminal = make_mirror_terminal(24, 100, 1024);
        let mut source = ConversationSource::new(PanelId(990 + second_post_turns as u64), PanelKind::Claude);
        source.set_test_paging_limits(24, 12, 16);
        let mut clock = Instant::now();

        feed_synthetic_claude_turns(&terminal, "first", 0, 6);
        feed_clear_banner(&terminal, AgentKind::Claude);
        feed_synthetic_claude_turns(&terminal, "middle", 0, 8);
        feed_clear_banner(&terminal, AgentKind::Claude);
        feed_synthetic_claude_turns(&terminal, "latest", 0, second_post_turns);
        step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

        while source.has_more_history_above() {
            assert_eq!(
                source.request_older_page(&terminal, &worker),
                PageRequestStatus::Scheduled
            );
            settle(&mut source, &worker);
            assert_contiguous_matches_one_shot(
                &format!("two_clears_{second_post_turns}"),
                AgentKind::Claude,
                &terminal,
                &source,
            );
        }
        let label = format!("two_clears_{second_post_turns}");
        assert_has_turns(
            &source,
            &["first turn 0000", "middle turn 0000", "latest turn 0000"],
            &label,
        );
        assert_eq!(clear_line_count(&source), 2, "{label}");
    }

    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

fn panel_kind_for_agent(kind: AgentKind) -> PanelKind {
    match kind {
        AgentKind::Claude => PanelKind::Claude,
        AgentKind::Codex => PanelKind::Codex,
        AgentKind::OpenCode => PanelKind::OpenCode,
        AgentKind::Agy => PanelKind::Agy,
        AgentKind::KiloCode => PanelKind::KiloCode,
        AgentKind::Pi => PanelKind::Pi,
        AgentKind::Grok => PanelKind::Grok,
    }
}

#[test]
fn recorded_fixtures_page_by_page_replay_matches_one_shot() {
    let worker = ConversationWorker::new();
    let root = conversation_fixtures_root();
    let manifest_raw = fs::read_to_string(root.join("expected").join("manifest.json")).expect("read manifest.json");
    let entries: Vec<ManifestEntry> = serde_json::from_str(&manifest_raw).expect("parse manifest.json");
    assert!(!entries.is_empty());

    let mut replayed_count = 0usize;
    let mut multi_page_fixtures = Vec::new();

    for (idx, entry) in entries.iter().enumerate() {
        let Some(agent_kind) = parse_manifest_agent_kind(&entry.agent_kind) else {
            continue;
        };
        let fixture_path = root.join("terminal").join(&entry.file);
        let raw = fs::read_to_string(&fixture_path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", fixture_path.display()));
        let unescaped = raw.replace("\\x1b", "\x1b").replace("\\x20", " ");
        let raw_lines: Vec<&str> = unescaped.split('\n').collect();
        let cols = entry
            .options
            .view_state_cols
            .and_then(|c| u16::try_from(c).ok())
            .unwrap_or(140)
            .max(40);

        let tail_window = if raw_lines.len() > 80 { 48 } else { 20 };
        let page_lines = if raw_lines.len() > 80 { 24 } else { 10 };
        let term_rows = if raw_lines.len() > 80 { 30u16 } else { 12u16 };

        let terminal = make_mirror_terminal(term_rows, cols, PANEL_SCROLLBACK_LIMIT);
        feed_lines(&terminal, &raw_lines);

        let mut source = ConversationSource::new(PanelId(2000 + idx as u64), panel_kind_for_agent(agent_kind));
        source.set_test_paging_limits(tail_window, page_lines, 16);
        let mut clock = Instant::now();
        step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

        replayed_count += 1;
        if source.history_view().is_none() {
            // Confirm one-shot on the terminal's tail also has no conversation form.
            let oracle = extract_full_terminal_lines_oracle(&terminal, raw_lines.len() as u64);
            let slice_start = oracle.lines.len().saturating_sub(tail_window);
            let tail_slice = TerminalLines {
                base_line: oracle.base_line + slice_start as u64,
                lines: oracle.lines[slice_start..].to_vec(),
            };
            let one_shot = document::build(agent_kind, &tail_slice, None);
            assert!(
                !one_shot.has_conversation_form,
                "fixture {} had no history_view even though one-shot has conversation form",
                entry.file
            );
            continue;
        }

        assert_contiguous_matches_one_shot(&format!("fixture:{}/tail", entry.file), agent_kind, &terminal, &source);

        let mut page_steps = 0usize;
        while source.has_more_history_above() {
            let status = source.request_older_page(&terminal, &worker);
            if status != PageRequestStatus::Scheduled {
                break;
            }
            settle(&mut source, &worker);
            page_steps += 1;
            assert!(page_steps <= 200, "fixture {} paging did not terminate", entry.file);
            assert_contiguous_matches_one_shot(
                &format!("fixture:{}/page_{page_steps}", entry.file),
                agent_kind,
                &terminal,
                &source,
            );
        }

        if page_steps > 0 {
            multi_page_fixtures.push(entry.file.clone());
        }

        // Verify final full-history equality against one-shot when within MAX_PARSED_LINES.
        let ranges = source.loaded_page_ranges();
        let live_end = ranges.last().map_or(0, |r| r.end_line);
        let oldest = ranges.first().map_or(0, |r| r.start_line);
        let full = extract_full_terminal_lines_oracle(&terminal, live_end);
        let contiguous = ranges.windows(2).all(|w| w[0].end_line == w[1].start_line);
        if contiguous && full.lines.len() <= ReaderLimits::MAX_PARSED_LINES && oldest == full.base_line {
            let expected = document::build(agent_kind, &full, None);
            let actual = source.history_view().expect("final fixture view").document;
            assert_eq!(
                actual.blocks, expected.blocks,
                "fixture {} final blocks diverged from full one-shot",
                entry.file
            );
        }
    }

    assert!(
        replayed_count >= 10,
        "expected >= 10 manifest fixtures, got {replayed_count}"
    );
    for expected_multi in [
        "claude-long-33turns.txt",
        "claude-long-60turns.txt",
        "claude-scrollback-turn1.txt",
    ] {
        assert!(
            multi_page_fixtures.iter().any(|name| name == expected_multi),
            "expected {expected_multi} to load multiple pages, saw: {multi_page_fixtures:?}"
        );
    }

    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn live_screen_footer_shrink_keeps_loaded_older_pages_and_matches_one_shot() {
    let worker = ConversationWorker::new();
    let terminal = make_mirror_terminal(30, 100, 1024);
    let mut source = ConversationSource::new(PanelId(801), PanelKind::Codex);
    source.set_test_paging_limits(80, 24, 8);
    let mut clock = Instant::now();

    let mut initial = Vec::new();
    for idx in 0..45 {
        initial.push(format!("› Codex prompt {idx:03}"));
        initial.push(format!("• Codex answer {idx:03} line alpha."));
        initial.push(String::new());
    }
    let initial_refs: Vec<&str> = initial.iter().map(String::as_str).collect();
    feed_lines(&terminal, &initial_refs);
    // Live screen shows a 3-row working footer below the last answer.
    terminal.feed_test_bytes(b"  \xe2\x80\xa2 Working (12s \xe2\x80\xa2 esc to interrupt)\r\n\r\n\xe2\x80\xba \r\n");
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

    // Load older pages above the tail.
    let mut loads = 0usize;
    while source.has_more_history_above() && loads < 4 {
        assert_eq!(
            source.request_older_page(&terminal, &worker),
            PageRequestStatus::Scheduled
        );
        settle(&mut source, &worker);
        loads += 1;
        assert_contiguous_matches_one_shot(&format!("footer_load_{loads}"), AgentKind::Codex, &terminal, &source);
    }
    let older_before = source.older_page_count();
    let oldest_before = source.oldest_loaded_line();
    let end_before = source.loaded_page_ranges().last().map_or(0, |r| r.end_line);
    assert!(older_before >= 1, "expected older pages loaded before footer shrink");

    // Erase the 3-row live-screen working footer so trailing non-blank screen
    // rows shrink by 2 lines while scrollback is untouched.
    terminal.feed_test_bytes(b"\x1b[3A\x1b[J\xe2\x80\xba ");
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

    let end_after = source.loaded_page_ranges().last().map_or(0, |r| r.end_line);
    assert!(
        end_after < end_before,
        "expected live-screen footer shrink ({end_after} < {end_before})"
    );
    assert_eq!(
        source.older_page_count(),
        older_before,
        "live-screen footer shrink must not drop loaded older pages"
    );
    assert_eq!(source.oldest_loaded_line(), oldest_before);
    assert_ne!(
        source.last_history_generation_change().map(|c| c.reason),
        Some(HistoryGenerationChangeReason::MonotonicRestart)
    );
    assert_contiguous_matches_one_shot("after_footer_shrink", AgentKind::Codex, &terminal, &source);

    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn reload_after_release_and_streaming_refreshes_tail_and_matches_one_shot() {
    let worker = ConversationWorker::new();
    let terminal = make_mirror_terminal(30, 100, 1024);
    let mut source = ConversationSource::new(PanelId(802), PanelKind::Claude);
    source.set_test_paging_limits(80, 24, 8);
    let mut clock = Instant::now();

    feed_synthetic_claude_turns(&terminal, "reseed", 0, 45);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

    // Load one older page so `paged_doc.tail()` is populated, then release all
    // older pages so subsequent streaming takes the tail-only fast path.
    assert_eq!(
        source.request_older_page(&terminal, &worker),
        PageRequestStatus::Scheduled
    );
    settle(&mut source, &worker);
    assert!(source.older_page_count() >= 1);

    let tail_range = *source.loaded_page_ranges().last().expect("tail range");
    assert!(source.release_outside(tail_range, &worker));
    settle(&mut source, &worker);
    assert_eq!(source.older_page_count(), 0);

    // Stream new turns well past the previous tail window while older_store is empty.
    feed_synthetic_claude_turns(&terminal, "reseed", 45, 35);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    assert_eq!(source.older_page_count(), 0);
    assert!(source.has_more_history_above());

    // Now reload older pages all the way to the top: worker must refresh the
    // stale `paged_doc.tail()` before joining the newly loaded older page.
    let mut loads = 0usize;
    while source.has_more_history_above() && loads < 15 {
        assert_eq!(
            source.request_older_page(&terminal, &worker),
            PageRequestStatus::Scheduled
        );
        settle(&mut source, &worker);
        loads += 1;
        assert_contiguous_matches_one_shot(
            &format!("reload_after_stream_{loads}"),
            AgentKind::Claude,
            &terminal,
            &source,
        );
    }
    assert!(
        loads >= 3,
        "expected multiple page reloads after streaming, got {loads}"
    );
    assert_eq!(source.oldest_loaded_line(), Some(0));

    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}
