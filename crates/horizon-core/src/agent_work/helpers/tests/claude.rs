use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::PanelKind;
use crate::agent_work::TokenTotals;

use super::super::claude::{CLAUDE_RUNNING_WINDOW_MS, ClaudeScanContext, ClaudeSessionState, FOLDER_LIST_INTERVAL};
use super::super::scan::{
    HelperFileScanState, MAX_SUBAGENT_FILES, TranscriptWorkState, current_uid, list_subagent_files,
};
use super::super::{HelperLookup, HelperState, HelpersCache, MAX_HELPER_ROWS};
use super::{assistant_line, result_line, set_mtime_ms, user_line};

fn scan_ctx(now_ms: u64, now: Instant, parent_lives: bool) -> ClaudeScanContext<'static> {
    ClaudeScanContext {
        expected_uid: current_uid(),
        parent_lives,
        now_ms,
        now,
        session_scan_budget: 16 * 1024 * 1024,
        open_count: None,
    }
}

fn write_claude_classification_fixtures(subagents: &std::path::Path, now_ms: u64) {
    let nested = subagents.join("workflows/run-42");
    let too_deep = nested.join("extra-level");
    fs::create_dir_all(&too_deep).expect("dirs");

    let running_jsonl = subagents.join("agent-r1.jsonl");
    fs::write(
        &running_jsonl,
        format!(
            "{}{}",
            user_line("2026-12-28T09:58:00.000Z"),
            assistant_line(
                Some("req-1"),
                None,
                Some("tool_use"),
                TokenTotals {
                    input: 100,
                    cache_write: 200,
                    cache_read: 300,
                    output: 40,
                }
            )
        ),
    )
    .expect("running jsonl");
    fs::write(
        subagents.join("agent-r1.meta.json"),
        json!({
            "name": "Check\u{202E}tests",
            "description": "Fallback desc",
            "agentType": "Explore",
            "model": "claude-haiku-4-5"
        })
        .to_string(),
    )
    .expect("running meta");
    set_mtime_ms(&running_jsonl, now_ms - 5 * 60_000);

    let unknown_jsonl = nested.join("agent-u1.jsonl");
    fs::write(&unknown_jsonl, user_line("2026-12-28T07:00:00.000Z")).expect("unknown jsonl");
    fs::write(
        nested.join("agent-u1.meta.json"),
        json!({"description": "Audit workflow", "agentType": "general-purpose"}).to_string(),
    )
    .expect("unknown meta");
    set_mtime_ms(&unknown_jsonl, now_ms - CLAUDE_RUNNING_WINDOW_MS - 60_000);

    let ended_turn = subagents.join("agent-e1.jsonl");
    fs::write(
        &ended_turn,
        assistant_line(
            Some("req-e1"),
            None,
            Some("end_turn"),
            TokenTotals {
                input: 10,
                cache_write: 0,
                cache_read: 500,
                output: 90,
            },
        ),
    )
    .expect("ended jsonl");
    fs::write(
        subagents.join("agent-e1.meta.json"),
        json!({"agentType": "Plan"}).to_string(),
    )
    .expect("ended meta");
    set_mtime_ms(&ended_turn, now_ms - 60_000);

    let ended_seq = subagents.join("agent-e2.jsonl");
    fs::write(
        &ended_seq,
        assistant_line(
            Some("req-e2"),
            None,
            Some("stop_sequence"),
            TokenTotals {
                input: 20,
                cache_write: 0,
                cache_read: 0,
                output: 30,
            },
        ),
    )
    .expect("stop_sequence jsonl");
    set_mtime_ms(&ended_seq, now_ms - 120_000);

    let ended_res = subagents.join("agent-e3.jsonl");
    fs::write(
        &ended_res,
        format!("{}{}", user_line("2026-12-28T09:50:00.000Z"), result_line()),
    )
    .expect("result jsonl");
    set_mtime_ms(&ended_res, now_ms - 180_000);

    let ended_fin = subagents.join("agent-e4.jsonl");
    fs::write(&ended_fin, user_line("2026-12-28T09:59:00.000Z")).expect("finished jsonl");
    fs::write(
        subagents.join("agent-e4.meta.json"),
        json!({"name": "Finished meta", "finished": true}).to_string(),
    )
    .expect("finished meta");
    set_mtime_ms(&ended_fin, now_ms - 10_000);

    fs::write(too_deep.join("agent-deep.jsonl"), user_line("2026-12-28T09:59:00.000Z")).expect("deep");
}

#[test]
fn claude_discovers_nested_workflows_picks_name_priority_and_classifies_states() {
    let dir = tempfile::tempdir().expect("tempdir");
    let subagents = dir.path().join("sess-1/subagents");
    let now_ms = 1_796_904_000_000u64;
    let now = Instant::now();
    write_claude_classification_fixtures(&subagents, now_ms);

    let mut state = ClaudeSessionState::default();
    let live = state.resolve_dir(&subagents, scan_ctx(now_ms, now, true));
    assert!(live.complete);
    assert_eq!(live.ended_count, 4);
    assert_eq!(live.ended_tokens.total(), 650);
    assert!(live.rows.iter().all(|h| h.id != "deep"));

    let by_id = |id: &str| live.rows.iter().find(|h| h.id == id).expect(id);
    assert_eq!(by_id("r1").state, HelperState::Running);
    assert_eq!(by_id("r1").name, "Checktests");
    assert_eq!(by_id("r1").kind, "Explore");
    assert_eq!(by_id("r1").model.as_deref(), Some("claude-haiku-4-5"));
    assert_eq!(by_id("r1").tokens.map(TokenTotals::total), Some(640));

    assert_eq!(by_id("u1").state, HelperState::Unknown);
    assert_eq!(by_id("u1").name, "Audit workflow");
    assert_eq!(by_id("u1").kind, "general-purpose");

    assert_eq!(by_id("e1").state, HelperState::Ended);
    assert_eq!(by_id("e1").name, "Plan");
    assert_eq!(by_id("e1").model.as_deref(), Some("claude-sonnet-4-6"));
    assert_eq!(by_id("e2").state, HelperState::Ended);
    assert_eq!(by_id("e3").state, HelperState::Ended);
    assert_eq!(by_id("e4").state, HelperState::Ended);

    let dead = state.resolve_dir(&subagents, scan_ctx(now_ms, now, false));
    assert_eq!(dead.running_count(), 0);
    assert_eq!(dead.unknown_count(), 0);
    assert_eq!(dead.ended_count, 6);
}

#[test]
fn a_helper_that_answers_and_starts_again_returns_to_running() {
    let dir = tempfile::tempdir().expect("tempdir");
    let subagents = dir.path().join("sess-reopen/subagents");
    fs::create_dir_all(&subagents).expect("dir");
    let path = subagents.join("agent-re1.jsonl");
    let now_ms = 1_796_904_000_000u64;
    let t0 = Instant::now();

    fs::write(
        &path,
        assistant_line(
            Some("req-1"),
            None,
            Some("end_turn"),
            TokenTotals {
                input: 100,
                cache_write: 0,
                cache_read: 0,
                output: 50,
            },
        ),
    )
    .expect("answer");
    set_mtime_ms(&path, now_ms - 60_000);

    let mut state = ClaudeSessionState::default();
    let first = state.resolve_dir(&subagents, scan_ctx(now_ms, t0, true));
    assert_eq!(first.rows.len(), 1);
    assert_eq!(first.rows[0].state, HelperState::Ended);

    let mut file = OpenOptions::new().append(true).open(&path).expect("append");
    file.write_all(user_line("2026-12-28T10:01:00.000Z").as_bytes())
        .expect("reopen");
    drop(file);
    set_mtime_ms(&path, now_ms - 5_000);

    let second = state.resolve_dir(&subagents, scan_ctx(now_ms, t0 + Duration::from_secs(1), true));
    assert_eq!(second.rows.len(), 1);
    assert_eq!(second.rows[0].state, HelperState::Running);
    assert_eq!(second.rows[0].tokens.map(TokenTotals::total), Some(150));
}

#[test]
fn half_written_last_line_is_completed_on_the_next_poll_without_double_counting() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("agent-half.jsonl");
    let line1 = assistant_line(
        Some("req-1"),
        None,
        Some("tool_use"),
        TokenTotals {
            input: 10,
            cache_write: 20,
            cache_read: 30,
            output: 40,
        },
    );
    let line2_full = assistant_line(
        Some("req-2"),
        None,
        Some("end_turn"),
        TokenTotals {
            input: 5,
            cache_write: 0,
            cache_read: 100,
            output: 25,
        },
    );
    let split_at = line2_full.len() / 2;
    fs::write(&path, format!("{line1}{}", &line2_full[..split_at])).expect("write partial");

    let mut scan = HelperFileScanState::default();
    let mut budget = 1024 * 1024;
    assert_eq!(scan.scan(&path, current_uid(), &mut budget, None), Some(true));
    assert_eq!(scan.work_state, TranscriptWorkState::Open);
    assert_eq!(scan.tokens().map(TokenTotals::total), Some(100));
    assert_eq!(scan.offset, line1.len() as u64);

    let mut file = OpenOptions::new().append(true).open(&path).expect("append rest");
    file.write_all(&line2_full.as_bytes()[split_at..]).expect("finish line");
    drop(file);

    let mut budget = 1024 * 1024;
    assert_eq!(scan.scan(&path, current_uid(), &mut budget, None), Some(true));
    assert_eq!(scan.work_state, TranscriptWorkState::Answered);
    assert_eq!(scan.tokens().map(TokenTotals::total), Some(230));
    assert_eq!(scan.offset, (line1.len() + line2_full.len()) as u64);
}

#[test]
fn oversized_line_is_skipped_and_following_lines_still_scan() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("agent-bigline.jsonl");
    let first = assistant_line(
        Some("req-1"),
        None,
        Some("end_turn"),
        TokenTotals {
            input: 50,
            cache_write: 0,
            cache_read: 0,
            output: 10,
        },
    );
    let huge_user = format!(r#"{{"type":"user","text":"{}"}}"#, "x".repeat(4_000)) + "\n";
    let third = assistant_line(
        Some("req-2"),
        None,
        Some("end_turn"),
        TokenTotals {
            input: 70,
            cache_write: 0,
            cache_read: 0,
            output: 20,
        },
    );
    fs::write(&path, format!("{first}{huge_user}")).expect("write with oversized");

    let mut scan = HelperFileScanState::default();
    let mut budget = 1024 * 1024;
    assert_eq!(
        scan.scan_with_line_budget(&path, current_uid(), &mut budget, 512, None),
        Some(true)
    );
    assert_eq!(scan.work_state, TranscriptWorkState::Open);
    assert_eq!(scan.tokens().map(TokenTotals::total), Some(60));

    let mut file = OpenOptions::new().append(true).open(&path).expect("append");
    file.write_all(third.as_bytes()).expect("append third");
    drop(file);

    let mut budget = 1024 * 1024;
    assert_eq!(
        scan.scan_with_line_budget(&path, current_uid(), &mut budget, 512, None),
        Some(true)
    );
    assert_eq!(scan.work_state, TranscriptWorkState::Answered);
    assert_eq!(scan.tokens().map(TokenTotals::total), Some(150));
}

#[test]
fn one_request_on_three_lines_counts_one_time_by_request_id_or_message_id() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("agent-dedup.jsonl");
    let mut content = String::new();
    for (stop, out) in [(None, 5), (None, 40), (Some("tool_use"), 120)] {
        content.push_str(&assistant_line(
            Some("req-same"),
            Some("msg-1"),
            stop,
            TokenTotals {
                input: 10,
                cache_write: 200,
                cache_read: 1_000,
                output: out,
            },
        ));
    }
    for out in [10, 10, 10] {
        content.push_str(&assistant_line(
            None,
            Some("msg-only"),
            Some("end_turn"),
            TokenTotals {
                input: 5,
                cache_write: 0,
                cache_read: 500,
                output: out,
            },
        ));
    }
    fs::write(&path, content).expect("write dedup");

    let mut scan = HelperFileScanState::default();
    let mut budget = 1024 * 1024;
    assert_eq!(scan.scan(&path, current_uid(), &mut budget, None), Some(true));
    assert_eq!(
        scan.tokens(),
        Some(TokenTotals {
            input: 15,
            cache_write: 200,
            cache_read: 1_500,
            output: 130,
        })
    );
}

#[test]
fn folder_with_2500_files_stops_at_limit_and_marks_incomplete() {
    let dir = tempfile::tempdir().expect("tempdir");
    let subagents = dir.path().join("sess-many/subagents");
    fs::create_dir_all(&subagents).expect("dir");
    for i in 0..2_500usize {
        File::create(subagents.join(format!("agent-{i:04}.jsonl"))).expect("create");
    }

    let listing = list_subagent_files(&subagents, current_uid());
    assert!(listing.truncated);
    assert!(listing.files.len() <= MAX_SUBAGENT_FILES);

    let mut state = ClaudeSessionState::default();
    let resolved = state.resolve_dir(&subagents, scan_ctx(1_796_904_000_000, Instant::now(), true));
    assert!(!resolved.complete);
    assert!(resolved.rows.len() <= MAX_HELPER_ROWS);
}

#[cfg(unix)]
#[test]
fn symbolic_links_are_ignored_for_files_meta_and_directories() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().expect("tempdir");
    let outside = dir.path().join("outside");
    fs::create_dir_all(&outside).expect("outside");
    let real_jsonl = outside.join("agent-leak.jsonl");
    fs::write(&real_jsonl, user_line("2026-12-28T10:00:00.000Z")).expect("outside jsonl");
    let real_meta = outside.join("secret.meta.json");
    fs::write(&real_meta, r#"{"name":"Secret symlink meta"}"#).expect("outside meta");

    let subagents = dir.path().join("sess-sym/subagents");
    fs::create_dir_all(&subagents).expect("subagents");
    symlink(&real_jsonl, subagents.join("agent-link.jsonl")).expect("symlink jsonl");
    symlink(&outside, subagents.join("linked-dir")).expect("symlink dir");

    let regular = subagents.join("agent-ok.jsonl");
    fs::write(&regular, user_line("2026-12-28T10:00:00.000Z")).expect("regular");
    symlink(&real_meta, subagents.join("agent-ok.meta.json")).expect("symlink meta");

    let mut state = ClaudeSessionState::default();
    let resolved = state.resolve_dir(&subagents, scan_ctx(1_796_904_000_000, Instant::now(), true));
    assert_eq!(resolved.rows.len(), 1);
    assert_eq!(resolved.rows[0].id, "ok");
    assert_eq!(resolved.rows[0].name, "ok");

    let linked_subagents = dir.path().join("sess-link/subagents");
    fs::create_dir_all(dir.path().join("sess-link")).expect("sess-link");
    symlink(&subagents, &linked_subagents).expect("symlink subagents");
    let listing = list_subagent_files(&linked_subagents, current_uid());
    assert!(listing.files.is_empty());
}

#[test]
fn file_that_shrinks_or_is_replaced_starts_again_from_zero() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("agent-shrink.jsonl");
    let line_a = assistant_line(
        Some("req-a"),
        None,
        Some("end_turn"),
        TokenTotals {
            input: 1_000,
            cache_write: 0,
            cache_read: 0,
            output: 200,
        },
    );
    let line_b = assistant_line(
        Some("req-b"),
        None,
        Some("end_turn"),
        TokenTotals {
            input: 2_000,
            cache_write: 0,
            cache_read: 0,
            output: 300,
        },
    );
    fs::write(&path, format!("{line_a}{line_b}")).expect("initial");

    let mut scan = HelperFileScanState::default();
    let mut budget = 1024 * 1024;
    assert_eq!(scan.scan(&path, current_uid(), &mut budget, None), Some(true));
    assert_eq!(scan.tokens().map(TokenTotals::total), Some(3_500));

    let shorter = assistant_line(
        Some("req-new"),
        None,
        Some("tool_use"),
        TokenTotals {
            input: 42,
            cache_write: 0,
            cache_read: 0,
            output: 8,
        },
    );
    fs::write(&path, &shorter).expect("shrink");

    let mut budget = 1024 * 1024;
    assert_eq!(scan.scan(&path, current_uid(), &mut budget, None), Some(true));
    assert_eq!(scan.work_state, TranscriptWorkState::Open);
    assert_eq!(scan.tokens().map(TokenTotals::total), Some(50));
    assert_eq!(scan.offset, shorter.len() as u64);
}

#[test]
fn session_without_subagents_folder_returns_empty_complete() {
    let dir = tempfile::tempdir().expect("tempdir");
    let transcript = dir.path().join("project/sess-empty.jsonl");
    fs::create_dir_all(transcript.parent().expect("parent")).expect("dir");
    fs::write(&transcript, "{}\n").expect("transcript");

    let mut cache = HelpersCache::default();
    let result = cache.resolve(HelperLookup {
        kind: PanelKind::Claude,
        user_home: Some(dir.path()),
        session_id: Some("sess-empty"),
        transcript_path: Some(&transcript),
        parent_lives: true,
        now_ms: 1_796_904_000_000,
        now: Instant::now(),
    });
    let helpers = result.expect("known empty helpers for Claude");
    assert!(helpers.is_empty());
    assert!(helpers.complete);
    assert_eq!(helpers.ended_count, 0);
}

/// An answer of a helper with `pad` extra bytes on its line.
fn padded_answer(request: &str, pad: usize) -> String {
    let record = json!({
        "type": "assistant",
        "requestId": request,
        "message": {
            "stop_reason": "end_turn",
            "content": [{ "type": "text", "text": "x".repeat(pad) }],
            "usage": { "input_tokens": 100, "output_tokens": 50 }
        }
    });
    format!("{record}\n")
}

fn scan_ctx_with_budget(now: Instant, session_scan_budget: u64) -> ClaudeScanContext<'static> {
    ClaudeScanContext {
        session_scan_budget,
        ..scan_ctx(1_796_904_000_000, now, true)
    }
}

#[test]
fn multi_pass_budget_continues_from_offset_and_sets_complete_only_when_all_read() {
    let dir = tempfile::tempdir().expect("tempdir");
    let subagents = dir.path().join("sess-budget/subagents");
    fs::create_dir_all(&subagents).expect("dir");
    let text: String = (0..8).map(|i| padded_answer(&format!("req-{i}"), 20_000)).collect();
    fs::write(subagents.join("agent-big.jsonl"), text).expect("write");

    let t0 = Instant::now();
    let mut state = ClaudeSessionState::default();
    let pass1 = state.resolve_dir(&subagents, scan_ctx_with_budget(t0, 70_000));
    assert!(!pass1.complete);
    assert!(
        pass1.is_empty(),
        "a transcript that is not read to its end has no known state"
    );

    let mut passes = 1;
    let mut last = pass1;
    while !last.complete && passes < 10 {
        last = state.resolve_dir(&subagents, scan_ctx_with_budget(t0, 70_000));
        passes += 1;
    }
    assert!(last.complete);
    assert!(passes >= 3, "each pass reads at most its budget");
    assert_eq!(last.ended_count, 1);
    assert_eq!(last.ended_tokens.total(), 8 * 150);
}

#[test]
fn a_small_rest_of_the_budget_never_skips_a_normal_line() {
    let dir = tempfile::tempdir().expect("tempdir");
    let subagents = dir.path().join("sess-rest/subagents");
    fs::create_dir_all(&subagents).expect("dir");
    for helper in ["a", "b"] {
        let text: String = (0..2)
            .map(|i| padded_answer(&format!("{helper}-{i}"), 40_000))
            .collect();
        fs::write(subagents.join(format!("agent-{helper}.jsonl")), text).expect("write");
    }

    let t0 = Instant::now();
    let mut state = ClaudeSessionState::default();
    let first = state.resolve_dir(&subagents, scan_ctx_with_budget(t0, 100_000));
    assert!(!first.complete);
    assert_eq!(first.ended_count, 1);

    let second = state.resolve_dir(&subagents, scan_ctx_with_budget(t0, 100_000));
    assert!(second.complete);
    assert_eq!(second.ended_count, 2);
    assert_eq!(second.ended_tokens.total(), 4 * 150);
}

#[test]
fn many_polls_without_a_change_open_no_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let subagents = dir.path().join("sess-quiet/subagents");
    fs::create_dir_all(&subagents).expect("dir");
    let jsonl = subagents.join("agent-q1.jsonl");
    let meta = subagents.join("agent-q1.meta.json");
    fs::write(
        &jsonl,
        assistant_line(
            Some("req-1"),
            None,
            Some("end_turn"),
            TokenTotals {
                input: 10,
                cache_write: 0,
                cache_read: 0,
                output: 5,
            },
        ),
    )
    .expect("jsonl");
    fs::write(&meta, r#"{"name":"Quiet helper"}"#).expect("meta");

    let opens = AtomicUsize::new(0);
    let now_ms = 1_796_904_000_000u64;
    let t0 = Instant::now();
    let mut state = ClaudeSessionState::default();

    let first = state.resolve_dir(
        &subagents,
        ClaudeScanContext {
            expected_uid: current_uid(),
            parent_lives: true,
            now_ms,
            now: t0,
            session_scan_budget: 16 * 1024 * 1024,
            open_count: Some(&opens),
        },
    );
    assert!(first.complete);
    assert_eq!(opens.load(Ordering::Relaxed), 2);

    for step in 1..=10u64 {
        let again = state.resolve_dir(
            &subagents,
            ClaudeScanContext {
                expected_uid: current_uid(),
                parent_lives: true,
                now_ms: now_ms + step * 5_000,
                now: t0 + Duration::from_secs(step * 5),
                session_scan_budget: 16 * 1024 * 1024,
                open_count: Some(&opens),
            },
        );
        assert_eq!(again, first);
    }
    assert_eq!(
        opens.load(Ordering::Relaxed),
        2,
        "unchanged polls must never re-open files"
    );
}

#[test]
fn folder_listing_respects_10_second_interval() {
    let dir = tempfile::tempdir().expect("tempdir");
    let subagents = dir.path().join("sess-cadence/subagents");
    fs::create_dir_all(&subagents).expect("dir");
    let now_ms = 1_796_904_000_000u64;
    let t0 = Instant::now();
    let mut state = ClaudeSessionState::default();

    let initial = state.resolve_dir(&subagents, scan_ctx(now_ms, t0, true));
    assert!(initial.is_empty());

    let late = subagents.join("agent-late.jsonl");
    fs::write(&late, user_line("2026-12-28T10:00:00.000Z")).expect("late");
    set_mtime_ms(&late, now_ms);

    let before_interval = state.resolve_dir(&subagents, scan_ctx(now_ms + 5_000, t0 + Duration::from_secs(9), true));
    assert!(before_interval.is_empty());

    let after_interval = state.resolve_dir(&subagents, scan_ctx(now_ms + 10_000, t0 + FOLDER_LIST_INTERVAL, true));
    assert_eq!(after_interval.rows.len(), 1);
}
