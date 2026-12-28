use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use rusqlite::Connection;
use serde_json::json;

use super::super::super::repository::{MAX_JSONL_LINE_BYTES, MAX_JSONL_SCAN_BYTES};
use super::super::super::tokens::TokenTotals;
use super::super::codex::{CodexHelpersCache, CodexLookupContext};
use super::super::codex_base::BaseScanCounters;
use super::super::scan::current_uid;
use super::set_mtime_ms;

fn codex_meta_line(timestamp: &str) -> String {
    format!(
        "{}\n",
        json!({"timestamp": timestamp, "type": "session_meta", "payload": {"id": "codex-h", "timestamp": timestamp}})
    )
}

fn codex_token_count_line(timestamp: &str, total_tokens: u64, last_tokens: u64) -> String {
    format!(
        "{}\n",
        json!({
            "timestamp": timestamp,
            "type": "event_msg",
            "payload": {
                "type": "token_count",
                "info": {
                    "total_token_usage": {
                        "input_tokens": total_tokens,
                        "cached_input_tokens": 0,
                        "output_tokens": 0,
                        "total_tokens": total_tokens
                    },
                    "last_token_usage": {
                        "input_tokens": last_tokens,
                        "cached_input_tokens": 0,
                        "output_tokens": 0,
                        "total_tokens": last_tokens
                    }
                }
            }
        })
    )
}

fn codex_response_item_line(timestamp: &str, payload: &serde_json::Value) -> String {
    format!(
        "{}\n",
        json!({"timestamp": timestamp, "type": "response_item", "payload": payload})
    )
}

fn codex_output_line(timestamp: &str) -> String {
    codex_response_item_line(timestamp, &json!({"type": "reasoning", "summary": []}))
}

fn codex_padded_copied_line(timestamp: &str, pad: usize) -> String {
    format!(
        "{}\n",
        json!({
            "timestamp": timestamp,
            "type": "response_item",
            "payload": {"text": "x".repeat(pad)}
        })
    )
}

struct CodexRowSeed<'a> {
    id: &'a str,
    name: &'a str,
    tokens_used: Option<i64>,
    updated_at_ms: i64,
    rollout_path: Option<&'a str>,
}

fn create_codex_db_with_rows(db_path: &Path, rows: &[CodexRowSeed<'_>]) {
    let conn = Connection::open(db_path).expect("open sqlite");
    conn.execute_batch(
        "CREATE TABLE thread_spawn_edges (
            parent_thread_id TEXT NOT NULL,
            child_thread_id TEXT NOT NULL,
            status TEXT
        );
        CREATE TABLE threads (
            id TEXT PRIMARY KEY,
            agent_nickname TEXT,
            agent_role TEXT,
            model TEXT,
            tokens_used INTEGER,
            updated_at_ms INTEGER,
            rollout_path TEXT
        );",
    )
    .expect("schema");
    for row in rows {
        conn.execute(
            "INSERT INTO threads VALUES (?1, ?2, 'worker', 'gpt-6.2-astra', ?3, ?4, ?5)",
            rusqlite::params![row.id, row.name, row.tokens_used, row.updated_at_ms, row.rollout_path],
        )
        .expect("insert thread");
        conn.execute(
            "INSERT INTO thread_spawn_edges VALUES ('parent-1', ?1, 'open')",
            rusqlite::params![row.id],
        )
        .expect("insert edge");
    }
}

fn lookup_ctx<'a>(
    now_ms: u64,
    session_scan_budget: u64,
    open_count: Option<&'a AtomicUsize>,
    base_counters: Option<&'a BaseScanCounters>,
) -> CodexLookupContext<'a> {
    CodexLookupContext {
        session_id: "parent-1",
        parent_lives: true,
        now_ms,
        expected_uid: current_uid(),
        session_scan_budget,
        open_count,
        base_counters,
    }
}

fn input_tokens(count: u64) -> TokenTotals {
    TokenTotals {
        input: count,
        ..TokenTotals::ZERO
    }
}

#[test]
fn codex_helper_subtracts_copied_parent_base_from_tokens_used() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("state_5.sqlite");
    let sessions = dir.path().join("sessions/2026/12/28");
    let archived = dir.path().join("archived_sessions");
    fs::create_dir_all(&sessions).expect("sessions");
    fs::create_dir_all(&archived).expect("archived");

    let copied_rollout = sessions.join("rollout-copied.jsonl");
    let start = "2026-12-28T12:00:00.000Z";
    fs::write(
        &copied_rollout,
        format!(
            "{}{}{}{}",
            codex_meta_line(start),
            codex_token_count_line("2026-12-28T12:00:00.030Z", 40_000, 40_000),
            codex_token_count_line("2026-12-28T12:00:00.110Z", 100_000, 60_000),
            codex_token_count_line("2026-12-28T12:00:01.140Z", 115_000, 15_000),
        ),
    )
    .expect("write copied");

    // Also prove oversized `session_meta` (> 64 KiB) and `archived_sessions` work.
    let archived_rollout = archived.join("rollout-archived.jsonl");
    let big_meta = format!(
        "{{\"timestamp\":\"{start}\",\"type\":\"session_meta\",\"payload\":{{\"id\":\"codex-arch\",\"base_instructions\":\"{}\"}}}}\n",
        "p".repeat(MAX_JSONL_LINE_BYTES + 512)
    );
    fs::write(
        &archived_rollout,
        format!(
            "{}{}{}{}",
            big_meta,
            codex_meta_line("2026-12-01T08:00:00.000Z"),
            codex_token_count_line("2026-12-28T12:00:00.090Z", 80_000, 80_000),
            codex_token_count_line("2026-12-28T12:00:01.000Z", 92_000, 12_000),
        ),
    )
    .expect("write archived");

    let now_ms = 1_796_904_000_000i64;
    let copied_str = copied_rollout.to_string_lossy().into_owned();
    let archived_str = archived_rollout.to_string_lossy().into_owned();
    create_codex_db_with_rows(
        &db_path,
        &[
            CodexRowSeed {
                id: "child-copied",
                name: "Copied helper",
                tokens_used: Some(145_000),
                updated_at_ms: now_ms - 10_000,
                rollout_path: Some(&copied_str),
            },
            CodexRowSeed {
                id: "child-archived",
                name: "Archived helper",
                tokens_used: Some(110_000),
                updated_at_ms: now_ms - 20 * 60_000,
                rollout_path: Some(&archived_str),
            },
        ],
    );

    let mut cache = CodexHelpersCache::default();
    let helpers = cache
        .resolve_db_path(
            &db_path,
            lookup_ctx(u64::try_from(now_ms).expect("now"), MAX_JSONL_SCAN_BYTES, None, None),
        )
        .expect("helpers");
    assert!(helpers.complete);
    // child-copied: base = 115_000 - 15_000 = 100_000; tokens = 145_000 - 100_000 = 45_000.
    assert_eq!(helpers.rows[0].id, "child-copied");
    assert_eq!(helpers.rows[0].tokens, Some(input_tokens(45_000)));
    // child-archived: base = 92_000 - 12_000 = 80_000; tokens = 110_000 - 80_000 = 30_000.
    assert_eq!(helpers.rows[1].id, "child-archived");
    assert_eq!(helpers.rows[1].tokens, Some(input_tokens(30_000)));
    assert_eq!(helpers.ended_tokens.total(), 30_000);
    assert_eq!(helpers.total_tokens().total(), 75_000);
}

#[test]
fn codex_helper_base_when_total_continues_without_copied_records() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("state_5.sqlite");
    let sessions = dir.path().join("sessions");
    fs::create_dir_all(&sessions).expect("sessions");
    let rollout = sessions.join("rollout-cont.jsonl");
    fs::write(
        &rollout,
        format!(
            "{}{}{}",
            codex_meta_line("2026-12-28T12:00:00.000Z"),
            codex_output_line("2026-12-28T12:00:01.900Z"),
            codex_token_count_line("2026-12-28T12:00:02.000Z", 215_000, 15_000),
        ),
    )
    .expect("write");

    let now_ms = 1_796_904_000_000i64;
    let path_str = rollout.to_string_lossy().into_owned();
    create_codex_db_with_rows(
        &db_path,
        &[CodexRowSeed {
            id: "child-cont",
            name: "Continued",
            tokens_used: Some(235_000),
            updated_at_ms: now_ms - 5_000,
            rollout_path: Some(&path_str),
        }],
    );

    let mut cache = CodexHelpersCache::default();
    let helpers = cache
        .resolve_db_path(
            &db_path,
            lookup_ctx(u64::try_from(now_ms).expect("now"), MAX_JSONL_SCAN_BYTES, None, None),
        )
        .expect("helpers");
    assert!(helpers.complete);
    // base = 215_000 - 15_000 = 200_000; tokens = 235_000 - 200_000 = 35_000.
    assert_eq!(helpers.rows[0].tokens, Some(input_tokens(35_000)));
}

/// Codex repeats the newest total, for example when a rate limit arrives before the first own request ends.
/// The repeat still names the last request of the parent.
#[test]
fn codex_helper_base_skips_a_repeat_of_the_inherited_total() {
    let start = codex_meta_line("2026-12-28T12:00:00.000Z");
    let copied = codex_token_count_line("2026-12-28T12:00:00.100Z", 100_000, 60_000);
    let repeat = codex_token_count_line("2026-12-28T12:00:01.500Z", 100_000, 60_000);
    let person = codex_response_item_line(
        "2026-12-28T12:00:01.400Z",
        &json!({"type": "message", "role": "user", "content": []}),
    );
    let tool_result = codex_response_item_line(
        "2026-12-28T12:00:01.450Z",
        &json!({"type": "function_call_output", "call_id": "call-1", "output": "done"}),
    );
    let snapshot = codex_response_item_line("2026-12-28T12:00:01.460Z", &json!({"type": "ghost_snapshot"}));
    let output = codex_output_line("2026-12-28T12:00:04.000Z");
    let own = codex_token_count_line("2026-12-28T12:00:04.100Z", 112_000, 12_000);

    let with_copies = format!("{start}{copied}{repeat}{repeat}{output}{own}");
    let without_copies = format!("{start}{person}{tool_result}{snapshot}{repeat}{output}{own}");
    for (name, rollout) in [("copied", with_copies), ("continued", without_copies)] {
        assert_eq!(
            tokens_of_one_helper(&rollout, 130_000),
            Some(input_tokens(30_000)),
            "{name}: the base is the total of the parent"
        );
    }
    for (name, rollout) in [
        ("copied", format!("{start}{copied}{repeat}")),
        ("continued", format!("{start}{person}{tool_result}{snapshot}{repeat}")),
    ] {
        assert_eq!(
            tokens_of_one_helper(&rollout, 100_000),
            None,
            "{name}: no own request has ended"
        );
    }
}

fn tokens_of_one_helper(rollout: &str, tokens_used: i64) -> Option<TokenTotals> {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("state_5.sqlite");
    let sessions = dir.path().join("sessions");
    fs::create_dir_all(&sessions).expect("sessions");
    let path = sessions.join("rollout-one.jsonl");
    fs::write(&path, rollout).expect("write");
    let now_ms = 1_796_904_000_000i64;
    let path_str = path.to_string_lossy().into_owned();
    create_codex_db_with_rows(
        &db_path,
        &[CodexRowSeed {
            id: "child-one",
            name: "One",
            tokens_used: Some(tokens_used),
            updated_at_ms: now_ms - 5_000,
            rollout_path: Some(&path_str),
        }],
    );
    let helpers = CodexHelpersCache::default()
        .resolve_db_path(
            &db_path,
            lookup_ctx(u64::try_from(now_ms).expect("now"), MAX_JSONL_SCAN_BYTES, None, None),
        )
        .expect("helpers");
    helpers.rows[0].tokens
}

#[test]
fn codex_helper_with_normal_first_request_has_zero_base() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("state_5.sqlite");
    let sessions = dir.path().join("sessions");
    fs::create_dir_all(&sessions).expect("sessions");
    let rollout = sessions.join("rollout-normal.jsonl");
    fs::write(
        &rollout,
        format!(
            "{}{}{}",
            codex_meta_line("2026-12-28T12:00:00.000Z"),
            codex_output_line("2026-12-28T12:00:02.900Z"),
            codex_token_count_line("2026-12-28T12:00:03.000Z", 18_000, 18_000),
        ),
    )
    .expect("write");

    let now_ms = 1_796_904_000_000i64;
    let path_str = rollout.to_string_lossy().into_owned();
    create_codex_db_with_rows(
        &db_path,
        &[CodexRowSeed {
            id: "child-normal",
            name: "Normal",
            tokens_used: Some(42_000),
            updated_at_ms: now_ms - 5_000,
            rollout_path: Some(&path_str),
        }],
    );

    let mut cache = CodexHelpersCache::default();
    let helpers = cache
        .resolve_db_path(
            &db_path,
            lookup_ctx(u64::try_from(now_ms).expect("now"), MAX_JSONL_SCAN_BYTES, None, None),
        )
        .expect("helpers");
    assert!(helpers.complete);
    assert_eq!(helpers.rows[0].tokens, Some(input_tokens(42_000)));
}

#[test]
fn codex_helper_with_only_copied_records_reports_not_known_and_complete() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("state_5.sqlite");
    let sessions = dir.path().join("sessions");
    fs::create_dir_all(&sessions).expect("sessions");
    let rollout = sessions.join("rollout-only-copied.jsonl");
    fs::write(
        &rollout,
        format!(
            "{}{}{}",
            codex_meta_line("2026-12-28T12:00:00.000Z"),
            codex_token_count_line("2026-12-28T12:00:00.050Z", 50_000, 50_000),
            codex_token_count_line("2026-12-28T12:00:00.100Z", 100_000, 50_000),
        ),
    )
    .expect("write");

    let now_ms = 1_796_904_000_000i64;
    let path_str = rollout.to_string_lossy().into_owned();
    create_codex_db_with_rows(
        &db_path,
        &[CodexRowSeed {
            id: "child-only-copied",
            name: "Copying",
            tokens_used: Some(100_000),
            updated_at_ms: now_ms - 5_000,
            rollout_path: Some(&path_str),
        }],
    );

    let counters = BaseScanCounters::default();
    let mut cache = CodexHelpersCache::default();
    let now_u64 = u64::try_from(now_ms).expect("now");
    let first = cache
        .resolve_db_path(
            &db_path,
            lookup_ctx(now_u64, MAX_JSONL_SCAN_BYTES, None, Some(&counters)),
        )
        .expect("first");
    assert!(first.complete, "unknown base at EOF must not mark incomplete");
    assert_eq!(first.rows[0].tokens, None);
    assert_eq!(counters.opens.load(Ordering::Relaxed), 1);

    // Unchanged file must not be opened again.
    let second = cache
        .resolve_db_path(
            &db_path,
            lookup_ctx(now_u64, MAX_JSONL_SCAN_BYTES, None, Some(&counters)),
        )
        .expect("second");
    assert!(second.complete);
    assert_eq!(second.rows[0].tokens, None);
    assert_eq!(counters.opens.load(Ordering::Relaxed), 1);
}

#[test]
fn codex_helper_continues_from_offset_when_own_record_arrives_later() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("state_5.sqlite");
    let sessions = dir.path().join("sessions");
    fs::create_dir_all(&sessions).expect("sessions");
    let rollout = sessions.join("rollout-later.jsonl");
    let initial = format!(
        "{}{}{}",
        codex_meta_line("2026-12-28T12:00:00.000Z"),
        codex_padded_copied_line("2026-12-28T12:00:00.040Z", 4_000),
        codex_token_count_line("2026-12-28T12:00:00.090Z", 90_000, 90_000),
    );
    fs::write(&rollout, &initial).expect("write initial");

    let now_ms = 1_796_904_000_000i64;
    let path_str = rollout.to_string_lossy().into_owned();
    create_codex_db_with_rows(
        &db_path,
        &[CodexRowSeed {
            id: "child-later",
            name: "Waiter",
            tokens_used: Some(112_000),
            updated_at_ms: now_ms - 5_000,
            rollout_path: Some(&path_str),
        }],
    );

    let counters = BaseScanCounters::default();
    let mut cache = CodexHelpersCache::default();
    let now_u64 = u64::try_from(now_ms).expect("now");

    let pass1 = cache
        .resolve_db_path(
            &db_path,
            lookup_ctx(now_u64, MAX_JSONL_SCAN_BYTES, None, Some(&counters)),
        )
        .expect("pass1");
    assert!(pass1.complete);
    assert_eq!(pass1.rows[0].tokens, None);
    assert_eq!(counters.opens.load(Ordering::Relaxed), 1);
    let read_after_pass1 = counters.bytes_read.load(Ordering::Relaxed);
    assert_eq!(read_after_pass1, u64::try_from(initial.len()).expect("len"));

    // Append the first own record later.
    let appended = codex_token_count_line("2026-12-28T12:00:02.500Z", 102_000, 12_000);
    let mut file = OpenOptions::new().append(true).open(&rollout).expect("append");
    file.write_all(appended.as_bytes()).expect("write appended");
    drop(file);

    let pass2 = cache
        .resolve_db_path(
            &db_path,
            lookup_ctx(now_u64, MAX_JSONL_SCAN_BYTES, None, Some(&counters)),
        )
        .expect("pass2");
    assert!(pass2.complete);
    // base = 102_000 - 12_000 = 90_000; tokens = 112_000 - 90_000 = 22_000.
    assert_eq!(pass2.rows[0].tokens, Some(input_tokens(22_000)));
    assert_eq!(counters.opens.load(Ordering::Relaxed), 2);
    let read_in_pass2 = counters.bytes_read.load(Ordering::Relaxed) - read_after_pass1;
    assert_eq!(
        read_in_pass2,
        u64::try_from(appended.len()).expect("appended len"),
        "earlier bytes must not be read again"
    );
}

#[test]
fn codex_helper_known_base_never_reopens_file_when_tokens_used_grows() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("state_5.sqlite");
    let sessions = dir.path().join("sessions");
    fs::create_dir_all(&sessions).expect("sessions");
    let rollout = sessions.join("rollout-known.jsonl");
    fs::write(
        &rollout,
        format!(
            "{}{}{}",
            codex_meta_line("2026-12-28T12:00:00.000Z"),
            codex_token_count_line("2026-12-28T12:00:00.050Z", 100_000, 100_000),
            codex_token_count_line("2026-12-28T12:00:02.000Z", 120_000, 20_000),
        ),
    )
    .expect("write");

    let now_ms = 1_796_904_000_000i64;
    let path_str = rollout.to_string_lossy().into_owned();
    create_codex_db_with_rows(
        &db_path,
        &[CodexRowSeed {
            id: "child-known",
            name: "Growing",
            tokens_used: Some(120_000),
            updated_at_ms: now_ms - 5_000,
            rollout_path: Some(&path_str),
        }],
    );

    let db_opens = AtomicUsize::new(0);
    let counters = BaseScanCounters::default();
    let mut cache = CodexHelpersCache::default();
    let now_u64 = u64::try_from(now_ms).expect("now");

    let first = cache
        .resolve_db_path(
            &db_path,
            lookup_ctx(now_u64, MAX_JSONL_SCAN_BYTES, Some(&db_opens), Some(&counters)),
        )
        .expect("first");
    assert_eq!(first.rows[0].tokens, Some(input_tokens(20_000)));
    assert_eq!(db_opens.load(Ordering::Relaxed), 1);
    assert_eq!(counters.opens.load(Ordering::Relaxed), 1);

    // Grow both `tokens_used` in SQLite and the rollout file on disk.
    let conn = Connection::open(&db_path).expect("reopen sqlite");
    conn.execute("UPDATE threads SET tokens_used = 185000 WHERE id = 'child-known'", [])
        .expect("update tokens");
    drop(conn);
    set_mtime_ms(&db_path, now_u64 + 5_000);
    let mut file = OpenOptions::new().append(true).open(&rollout).expect("append rollout");
    file.write_all(codex_token_count_line("2026-12-28T12:00:10.000Z", 185_000, 65_000).as_bytes())
        .expect("write");
    drop(file);

    let second = cache
        .resolve_db_path(
            &db_path,
            lookup_ctx(now_u64 + 5_000, MAX_JSONL_SCAN_BYTES, Some(&db_opens), Some(&counters)),
        )
        .expect("second");
    assert_eq!(second.rows[0].tokens, Some(input_tokens(85_000)));
    assert_eq!(db_opens.load(Ordering::Relaxed), 2);
    assert_eq!(
        counters.opens.load(Ordering::Relaxed),
        1,
        "known base must never open the rollout file again"
    );
}

#[test]
fn codex_helper_budget_prioritizes_active_then_newest_ended_and_continues() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("state_5.sqlite");
    let sessions = dir.path().join("sessions");
    fs::create_dir_all(&sessions).expect("sessions");

    let write_padded_rollout = |name: &str, copied_lines: usize, base: u64, own: u64| -> String {
        let path = sessions.join(name);
        let mut content = codex_meta_line("2026-12-28T12:00:00.000Z");
        for _ in 0..copied_lines {
            content.push_str(&codex_padded_copied_line("2026-12-28T12:00:00.050Z", 20_000));
        }
        content.push_str(&codex_output_line("2026-12-28T12:00:01.900Z"));
        content.push_str(&codex_token_count_line("2026-12-28T12:00:02.000Z", base + own, own));
        fs::write(&path, content).expect("write padded");
        path.to_string_lossy().into_owned()
    };

    // Each padded line is ~20 KiB. Budget is 70 KiB per pass (> 64 KiB line limit):
    // - Running helper (small) finishes in pass 1.
    // - Newest ended helper (~120 KiB) stops mid-file in pass 1 and finishes in pass 2.
    // - Older ended helper waits until pass 3.
    let run_path = write_padded_rollout("rollout-run.jsonl", 0, 10_000, 5_000);
    let new_end_path = write_padded_rollout("rollout-new-end.jsonl", 6, 50_000, 10_000);
    let old_end_path = write_padded_rollout("rollout-old-end.jsonl", 1, 20_000, 7_000);

    let now_ms = 1_796_904_000_000i64;
    create_codex_db_with_rows(
        &db_path,
        &[
            CodexRowSeed {
                id: "ended-old",
                name: "Older ended",
                tokens_used: Some(37_000),
                updated_at_ms: now_ms - 60 * 60_000,
                rollout_path: Some(&old_end_path),
            },
            CodexRowSeed {
                id: "ended-new",
                name: "Newer ended",
                tokens_used: Some(80_000),
                updated_at_ms: now_ms - 20 * 60_000,
                rollout_path: Some(&new_end_path),
            },
            CodexRowSeed {
                id: "running-1",
                name: "Running",
                tokens_used: Some(25_000),
                updated_at_ms: now_ms - 10_000,
                rollout_path: Some(&run_path),
            },
        ],
    );

    let counters = BaseScanCounters::default();
    let mut cache = CodexHelpersCache::default();
    let now_u64 = u64::try_from(now_ms).expect("now");
    let budget = 70_000u64;

    let pass1 = cache
        .resolve_db_path(&db_path, lookup_ctx(now_u64, budget, None, Some(&counters)))
        .expect("pass1");
    assert!(!pass1.complete, "budget stopped before all bases were resolved");
    assert_eq!(pass1.rows[0].id, "running-1");
    assert_eq!(pass1.rows[0].tokens, Some(input_tokens(15_000)));
    assert_eq!(pass1.rows[1].id, "ended-new");
    assert_eq!(pass1.rows[1].tokens, None);
    assert_eq!(pass1.rows[2].id, "ended-old");
    assert_eq!(pass1.rows[2].tokens, None);

    let mut last = pass1;
    let mut passes = 1;
    while !last.complete && passes < 8 {
        last = cache
            .resolve_db_path(&db_path, lookup_ctx(now_u64, budget, None, Some(&counters)))
            .expect("next pass");
        passes += 1;
    }
    assert!(last.complete);
    assert!(passes >= 2);
    assert_eq!(last.rows[0].tokens, Some(input_tokens(15_000)));
    assert_eq!(last.rows[1].tokens, Some(input_tokens(30_000)));
    assert_eq!(last.rows[2].tokens, Some(input_tokens(17_000)));
    assert_eq!(last.ended_tokens.total(), 47_000);
}

#[test]
fn codex_helper_refuses_outside_paths_parent_traversal_and_symlinks() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("state_5.sqlite");
    let sessions = dir.path().join("sessions");
    let sub = sessions.join("2026");
    let outside = dir.path().join("outside");
    fs::create_dir_all(&sub).expect("sub");
    fs::create_dir_all(&outside).expect("outside");

    let valid_content = format!(
        "{}{}{}",
        codex_meta_line("2026-12-28T12:00:00.000Z"),
        codex_output_line("2026-12-28T12:00:01.900Z"),
        codex_token_count_line("2026-12-28T12:00:02.000Z", 10_000, 10_000),
    );
    let outside_file = outside.join("secret.jsonl");
    fs::write(&outside_file, &valid_content).expect("outside");
    let real_inside = sessions.join("real.jsonl");
    fs::write(&real_inside, &valid_content).expect("real");

    let traversal_path = sub.join("../real.jsonl");
    let outside_str = outside_file.to_string_lossy().into_owned();
    let traversal_str = traversal_path.to_string_lossy().into_owned();

    let mut rows = vec![
        CodexRowSeed {
            id: "c-outside",
            name: "Outside",
            tokens_used: Some(50_000),
            updated_at_ms: 1_796_903_990_000,
            rollout_path: Some(&outside_str),
        },
        CodexRowSeed {
            id: "c-traversal",
            name: "Traversal",
            tokens_used: Some(50_000),
            updated_at_ms: 1_796_903_980_000,
            rollout_path: Some(&traversal_str),
        },
    ];

    #[cfg(unix)]
    let (file_link_str, dir_link_file_str) = {
        use std::os::unix::fs::symlink;
        let file_link = sessions.join("link.jsonl");
        symlink(&real_inside, &file_link).expect("file symlink");
        let dir_link = sessions.join("linkdir");
        symlink(&outside, &dir_link).expect("dir symlink");
        (
            file_link.to_string_lossy().into_owned(),
            dir_link.join("secret.jsonl").to_string_lossy().into_owned(),
        )
    };
    #[cfg(unix)]
    {
        rows.push(CodexRowSeed {
            id: "c-file-symlink",
            name: "File symlink",
            tokens_used: Some(50_000),
            updated_at_ms: 1_796_903_970_000,
            rollout_path: Some(&file_link_str),
        });
        rows.push(CodexRowSeed {
            id: "c-dir-symlink",
            name: "Dir symlink",
            tokens_used: Some(50_000),
            updated_at_ms: 1_796_903_960_000,
            rollout_path: Some(&dir_link_file_str),
        });
    }

    create_codex_db_with_rows(&db_path, &rows);

    let counters = BaseScanCounters::default();
    let mut cache = CodexHelpersCache::default();
    let helpers = cache
        .resolve_db_path(
            &db_path,
            lookup_ctx(1_796_904_000_000, MAX_JSONL_SCAN_BYTES, None, Some(&counters)),
        )
        .expect("helpers");
    assert!(helpers.complete);
    assert_eq!(helpers.rows.len(), rows.len());
    assert!(helpers.rows.iter().all(|row| row.tokens.is_none()));
    assert_eq!(
        counters.opens.load(Ordering::Relaxed),
        0,
        "refused paths must never open"
    );
}

#[test]
fn codex_helper_tokens_used_below_base_reports_not_known() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("state_5.sqlite");
    let sessions = dir.path().join("sessions");
    fs::create_dir_all(&sessions).expect("sessions");
    let rollout = sessions.join("rollout-down.jsonl");
    fs::write(
        &rollout,
        format!(
            "{}{}{}",
            codex_meta_line("2026-12-28T12:00:00.000Z"),
            codex_token_count_line("2026-12-28T12:00:00.050Z", 100_000, 100_000),
            codex_token_count_line("2026-12-28T12:00:02.000Z", 120_000, 20_000),
        ),
    )
    .expect("write");

    let now_ms = 1_796_904_000_000i64;
    let path_str = rollout.to_string_lossy().into_owned();
    create_codex_db_with_rows(
        &db_path,
        &[CodexRowSeed {
            id: "child-down",
            name: "Rewound",
            tokens_used: Some(80_000),
            updated_at_ms: now_ms - 5_000,
            rollout_path: Some(&path_str),
        }],
    );

    let mut cache = CodexHelpersCache::default();
    let helpers = cache
        .resolve_db_path(
            &db_path,
            lookup_ctx(u64::try_from(now_ms).expect("now"), MAX_JSONL_SCAN_BYTES, None, None),
        )
        .expect("helpers");
    assert!(helpers.complete);
    // base is 100_000, tokens_used is 80_000 (< base): tokens must be not known.
    assert_eq!(helpers.rows[0].tokens, None);
}

#[test]
fn codex_database_without_rollout_path_or_tokens_used_still_shows_rows() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("state_5.sqlite");
    let conn = Connection::open(&db_path).expect("open sqlite");
    conn.execute_batch(
        "CREATE TABLE thread_spawn_edges (parent_thread_id TEXT, child_thread_id TEXT);
         CREATE TABLE threads (id TEXT PRIMARY KEY, agent_nickname TEXT, updated_at_ms INTEGER);
         INSERT INTO threads VALUES ('child-min', 'Minimal', 1796903990000);
         INSERT INTO thread_spawn_edges VALUES ('parent-1', 'child-min');",
    )
    .expect("schema");
    drop(conn);

    let mut cache = CodexHelpersCache::default();
    let helpers = cache
        .resolve_db_path(
            &db_path,
            lookup_ctx(1_796_904_000_000, MAX_JSONL_SCAN_BYTES, None, None),
        )
        .expect("helpers");
    assert!(helpers.complete);
    assert_eq!(helpers.rows.len(), 1);
    assert_eq!(helpers.rows[0].name, "Minimal");
    assert_eq!(helpers.rows[0].tokens, None);
}
