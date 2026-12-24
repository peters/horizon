use std::collections::HashMap;
use std::path::Path;

use horizon_sync_protocol::{
    DeviceRole, LineLogBatch, NodePublish, PanelKind, PanelSummary, PanelSyncCursor, RetentionPolicy, ScreenSnapshot,
    WorkspaceSummary, sanitize_ansi_sgr_line,
};
use proptest::prelude::*;
use rusqlite::{Connection, params};
use tempfile::tempdir;

use super::{
    SQL_LINES_ASC, STMT_STATS, StmtStats, apply_batch_tx, exec_cached, panel_exists, query_row_opt, read_lines,
    read_log_meta,
};
use crate::Result;
use crate::store::{HubStore, query_vec, sql_i64};

type PanelLogRow = (String, String, i64, i64, i64, i64);
type ScrollbackRow = (String, String, i64, i64, String, i64);

fn measure_stmt_stats<T>(f: impl FnOnce() -> T) -> (T, StmtStats) {
    struct ResetGuard;
    impl Drop for ResetGuard {
        fn drop(&mut self) {
            STMT_STATS.with(|slot| slot.set(None));
        }
    }
    STMT_STATS.with(|slot| slot.set(Some(StmtStats::default())));
    let _guard = ResetGuard;
    let out = f();
    let stats = STMT_STATS.with(|slot| slot.get().unwrap_or_default());
    (out, stats)
}

fn sum_panel_bytes_oracle(tx: &Connection, node_id: &str, panel_id: &str, ep_i: i64) -> Result<usize> {
    let sql =
        "SELECT COALESCE(SUM(byte_len), 0) FROM scrollback_lines WHERE node_id = ?1 AND panel_id = ?2 AND epoch = ?3";
    Ok(
        query_row_opt(tx, sql, params![node_id, panel_id, ep_i], |r| r.get::<_, i64>(0))?
            .and_then(|v| usize::try_from(v).ok())
            .unwrap_or(0),
    )
}

/// Exact `main` (`758d04cd4`) implementation of `apply_batch_tx` kept as the test oracle.
fn apply_batch_tx_oracle(tx: &Connection, b: &LineLogBatch, ret: RetentionPolicy) -> Result<Option<PanelSyncCursor>> {
    if !panel_exists(tx, &b.node_id, &b.panel_id)? {
        return Ok(None);
    }
    let Some(batch_end) = b.start_line_no.checked_add(b.lines.len() as u64) else {
        return Ok(None);
    };
    let (_, _, _) = (sql_i64(b.epoch)?, sql_i64(b.base_line_no)?, sql_i64(batch_end)?);
    let meta = read_log_meta(tx, &b.node_id, &b.panel_id)?.unwrap_or_default();
    let (mut ep, mut base, mut tail) = (meta.epoch, meta.base_line_no, meta.tail_line_no);
    if b.epoch < ep {
        return Ok(None);
    }
    if b.epoch > ep {
        exec_cached(
            tx,
            "DELETE FROM scrollback_lines WHERE node_id = ?1 AND panel_id = ?2 AND epoch < ?3",
            params![b.node_id, b.panel_id, sql_i64(b.epoch)?],
        )?;
        (ep, base, tail) = (b.epoch, b.base_line_no, b.base_line_no);
    }
    let ep_i = sql_i64(ep)?;
    if b.base_line_no > base {
        exec_cached(
            tx,
            "DELETE FROM scrollback_lines WHERE node_id = ?1 AND panel_id = ?2 AND epoch = ?3 AND line_no < ?4",
            params![b.node_id, b.panel_id, ep_i, sql_i64(b.base_line_no)?],
        )?;
        (base, tail) = (b.base_line_no, tail.max(b.base_line_no));
    }
    if b.start_line_no <= tail && batch_end > tail {
        let skip = usize::try_from(tail.saturating_sub(b.start_line_no))
            .unwrap_or(b.lines.len())
            .min(b.lines.len());
        let ins_sql = "INSERT OR IGNORE INTO scrollback_lines (node_id, panel_id, epoch, line_no, text, byte_len) VALUES (?1, ?2, ?3, ?4, ?5, ?6)";
        for raw in &b.lines[skip..] {
            let (Some(next_tail), Ok(tail_i)) = (tail.checked_add(1), sql_i64(tail)) else {
                break;
            };
            let clean = sanitize_ansi_sgr_line(raw);
            exec_cached(
                tx,
                ins_sql,
                params![b.node_id, b.panel_id, ep_i, tail_i, clean, sql_i64(clean.len() as u64)?],
            )?;
            tail = next_tail;
        }
        let line_floor = tail.saturating_sub(ret.max_lines as u64).max(base);
        if line_floor > base {
            exec_cached(
                tx,
                "DELETE FROM scrollback_lines WHERE node_id = ?1 AND panel_id = ?2 AND epoch = ?3 AND line_no < ?4",
                params![b.node_id, b.panel_id, ep_i, sql_i64(line_floor)?],
            )?;
            base = line_floor;
        }
        while tail.saturating_sub(base) > 1
            && sum_panel_bytes_oracle(tx, &b.node_id, &b.panel_id, ep_i)? > ret.max_bytes
        {
            exec_cached(
                tx,
                "DELETE FROM scrollback_lines WHERE node_id = ?1 AND panel_id = ?2 AND epoch = ?3 AND line_no = ?4",
                params![b.node_id, b.panel_id, ep_i, sql_i64(base)?],
            )?;
            base = base.saturating_add(1);
        }
    }
    let total_bytes = sum_panel_bytes_oracle(tx, &b.node_id, &b.panel_id, ep_i)?;
    let log_sql = "INSERT OR REPLACE INTO panel_logs (node_id, panel_id, epoch, base_line_no, tail_line_no, total_bytes) VALUES (?1, ?2, ?3, ?4, ?5, ?6)";
    exec_cached(
        tx,
        log_sql,
        params![
            b.node_id,
            b.panel_id,
            ep_i,
            sql_i64(base)?,
            sql_i64(tail)?,
            sql_i64(total_bytes as u64)?
        ],
    )?;
    Ok(Some(PanelSyncCursor {
        node_id: b.node_id.clone(),
        panel_id: b.panel_id.clone(),
        epoch: ep,
        acked_line_no: tail,
        known_screen_rev: 0,
        max_catchup_lines: 0,
    }))
}

fn flush_batches_oracle(
    store: &mut HubStore,
    batches: &[LineLogBatch],
    ret: RetentionPolicy,
) -> Result<Vec<PanelSyncCursor>> {
    if batches.is_empty() {
        return Ok(Vec::new());
    }
    let tx = store.imm_tx()?;
    let mut acks: HashMap<(String, String), PanelSyncCursor> = HashMap::new();
    for batch in batches {
        if let Some(cur) = apply_batch_tx_oracle(&tx, batch, ret)? {
            acks.insert((cur.node_id.clone(), cur.panel_id.clone()), cur);
        }
    }
    tx.commit()?;
    Ok(acks.into_values().collect())
}

fn open_seeded_store(path: &Path, panels: &[&str]) -> HubStore {
    let mut store = HubStore::open(path).expect("open store");
    store
        .issue_device("dev-home", "home-a", DeviceRole::Full, "node-a", 1_000)
        .expect("issue device");
    store
        .register_node_online("node-a", "dev-home", "home-a", 0, 1_000)
        .expect("register node");
    publish_panels(&mut store, 1, panels);
    store
}

fn publish_panels(store: &mut HubStore, catalog_rev: u64, panel_ids: &[&str]) {
    let ws = WorkspaceSummary {
        node_id: "node-a".into(),
        workspace_id: "ws-1".into(),
        name: "work".into(),
        cwd: "/home/demo".into(),
        ..WorkspaceSummary::default()
    };
    let panels = panel_ids
        .iter()
        .enumerate()
        .map(|(idx, pid)| PanelSummary {
            node_id: "node-a".into(),
            panel_id: (*pid).into(),
            workspace_id: "ws-1".into(),
            title: (*pid).into(),
            kind: PanelKind::Shell as i32,
            sort_order: u32::try_from(idx).expect("u32"),
            ..PanelSummary::default()
        })
        .collect();
    let publish = NodePublish {
        node_id: "node-a".into(),
        catalog_rev,
        workspaces: vec![ws],
        panels,
        ..NodePublish::default()
    };
    store
        .apply_node_publish(&publish, 1_000 + catalog_rev)
        .expect("publish");
}

fn svec(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

fn make_batch(panel_id: &str, epoch: u64, base_line_no: u64, start_line_no: u64, lines: Vec<String>) -> LineLogBatch {
    LineLogBatch {
        node_id: "node-a".into(),
        panel_id: panel_id.into(),
        epoch,
        base_line_no,
        start_line_no,
        lines,
    }
}

fn dump_store_state(store: &HubStore) -> (Vec<PanelLogRow>, Vec<ScrollbackRow>) {
    let logs = query_vec(
        &store.conn,
        "SELECT node_id, panel_id, epoch, base_line_no, tail_line_no, total_bytes FROM panel_logs ORDER BY node_id ASC, panel_id ASC",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
    )
    .expect("read panel_logs");
    let lines = query_vec(
        &store.conn,
        "SELECT node_id, panel_id, epoch, line_no, text, byte_len FROM scrollback_lines ORDER BY node_id ASC, panel_id ASC, epoch ASC, line_no ASC",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
    )
    .expect("read scrollback_lines");
    (logs, lines)
}

fn assert_total_bytes_equals_recomputed(store: &HubStore) {
    let (logs, _) = dump_store_state(store);
    for (node_id, panel_id, epoch, _base, _tail, total_bytes) in &logs {
        let recomputed: i64 = store
            .conn
            .query_row(
                "SELECT COALESCE(SUM(byte_len), 0) FROM scrollback_lines WHERE node_id = ?1 AND panel_id = ?2 AND epoch = ?3",
                params![node_id, panel_id, epoch],
                |r| r.get(0),
            )
            .expect("sum scrollback_lines");
        assert_eq!(
            *total_bytes, recomputed,
            "panel_logs.total_bytes drifted for ({node_id}, {panel_id}, ep={epoch})"
        );
    }
    let orphan_count: i64 = store
        .conn
        .query_row(
            "SELECT COUNT(*) FROM scrollback_lines s WHERE NOT EXISTS (SELECT 1 FROM panel_logs l WHERE l.node_id = s.node_id AND l.panel_id = s.panel_id)",
            [],
            |r| r.get(0),
        )
        .expect("check orphans");
    assert_eq!(
        orphan_count, 0,
        "scrollback_lines contains rows without a panel_logs row"
    );
}

fn sort_cursors(mut cursors: Vec<PanelSyncCursor>) -> Vec<PanelSyncCursor> {
    cursors.sort_by(|a, b| (&a.node_id, &a.panel_id).cmp(&(&b.node_id, &b.panel_id)));
    cursors
}

fn assert_matches_oracle(
    inc: &HubStore,
    ora: &HubStore,
    inc_cursors: Result<Vec<PanelSyncCursor>>,
    ora_cursors: Result<Vec<PanelSyncCursor>>,
    label: &str,
) {
    match (inc_cursors, ora_cursors) {
        (Ok(ic), Ok(oc)) => assert_eq!(sort_cursors(ic), sort_cursors(oc), "cursors diverged at {label}"),
        (Err(_), Err(_)) => {}
        (inc_res, ora_res) => panic!("result mismatch at {label}: inc={inc_res:?}, ora={ora_res:?}"),
    }
    assert_total_bytes_equals_recomputed(inc);
    assert_eq!(
        dump_store_state(inc),
        dump_store_state(ora),
        "store diverged at {label}"
    );
}

#[test]
fn eviction_results_match_main_oracle_on_recorded_sequences() {
    let dir = tempdir().expect("tempdir");
    let inc_path = dir.path().join("inc.sqlite");
    let ora_path = dir.path().join("ora.sqlite");
    let mut inc = open_seeded_store(&inc_path, &["p-1", "p-2"]);
    let mut ora = open_seeded_store(&ora_path, &["p-1", "p-2"]);
    let empty_screens = HashMap::new();

    let ret_small = RetentionPolicy {
        max_lines: 5,
        max_bytes: 25,
    };

    // Sequence 1: exact byte boundary, overflow by 1 byte, and single oversized line retaining 1 row.
    let seq1 = [
        make_batch("p-1", 1, 0, 0, svec(&["12345", "67890", "abcde"])),
        make_batch("p-1", 1, 0, 3, svec(&["fghij", "klmno"])),
        make_batch("p-1", 1, 0, 5, svec(&["p"])),
        make_batch("p-1", 1, 0, 6, svec(&["012345678901234567890123456789"])),
    ];
    // Sequence 2: line-count + byte eviction, ANSI SGR, UTF-8, empty lines, overlap, duplicate, gap.
    let seq2 = [
        make_batch(
            "p-2",
            1,
            0,
            0,
            svec(&[
                "",
                "\x1b[31mred\x1b[0m",
                "\x1b]0;title\x07kept",
                "æøå─│",
                "short",
                "another-longer-line",
                "tail-line",
            ]),
        ),
        make_batch("p-2", 1, 0, 4, svec(&["dup1", "dup2", "dup3", "new1"])),
        make_batch("p-2", 1, 0, 5, svec(&["ignored", "ignored2"])),
        make_batch("p-2", 1, 0, 20, svec(&["gap"])),
    ];
    // Sequence 3: caller-driven base_line_no trim (partial and full), epoch bump, stale epoch, unknown panel.
    let seq3 = [
        make_batch("p-2", 1, 6, 8, svec(&["after-partial-trim"])),
        make_batch("p-2", 1, 15, 15, svec(&["after-full-trim"])),
        make_batch("p-2", 2, 10, 10, svec(&["ep2-a", "ep2-b"])),
        make_batch("p-2", 1, 0, 0, svec(&["stale-epoch"])),
        make_batch("missing", 1, 0, 0, svec(&["unknown-panel"])),
    ];
    for (tag, seq) in [
        ("seq1", seq1.as_slice()),
        ("seq2", seq2.as_slice()),
        ("seq3", seq3.as_slice()),
    ] {
        for (idx, batch) in seq.iter().enumerate() {
            let ic = inc.flush_staged_terminal_state(std::slice::from_ref(batch), &empty_screens, ret_small);
            let oc = flush_batches_oracle(&mut ora, std::slice::from_ref(batch), ret_small);
            assert_matches_oracle(&inc, &ora, ic, oc, &format!("{tag}[{idx}]"));
        }
    }

    // Sequence 4: multi-batch single flush on the same panel, panel delete + re-add, and disk reopen.
    let multi = [
        make_batch("p-1", 2, 0, 0, svec(&["aa", "bb", "cc"])),
        make_batch("p-1", 2, 1, 3, svec(&["dd", "eeeeeeeeee"])),
        make_batch("p-1", 2, 1, 5, svec(&["ffffffffffff"])),
    ];
    let ic = inc.flush_staged_terminal_state(&multi, &empty_screens, ret_small);
    let oc = flush_batches_oracle(&mut ora, &multi, ret_small);
    assert_matches_oracle(&inc, &ora, ic, oc, "seq4-multi");

    publish_panels(&mut inc, 2, &["p-1"]);
    publish_panels(&mut ora, 2, &["p-1"]);
    assert_total_bytes_equals_recomputed(&inc);
    assert_eq!(dump_store_state(&inc), dump_store_state(&ora));

    publish_panels(&mut inc, 3, &["p-1", "p-2"]);
    publish_panels(&mut ora, 3, &["p-1", "p-2"]);
    drop(inc);
    drop(ora);
    let mut inc = HubStore::open(&inc_path).expect("reopen inc");
    let mut ora = HubStore::open(&ora_path).expect("reopen ora");
    let post_reopen = make_batch("p-2", 1, 0, 0, vec!["reborn".into(), "after-reopen".into()]);
    let ic = inc.flush_staged_terminal_state(std::slice::from_ref(&post_reopen), &empty_screens, ret_small);
    let oc = flush_batches_oracle(&mut ora, std::slice::from_ref(&post_reopen), ret_small);
    assert_matches_oracle(&inc, &ora, ic, oc, "seq4-reopen");
}

#[test]
fn aborted_flush_transaction_preserves_total_bytes_invariant() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("hub.sqlite");
    let mut store = open_seeded_store(&db_path, &["p-1"]);
    let empty_screens = HashMap::new();
    let ret = RetentionPolicy {
        max_lines: 10,
        max_bytes: 120,
    };

    let seed = make_batch("p-1", 1, 0, 0, vec!["line-0".into(), "line-1".into(), "line-2".into()]);
    store
        .flush_staged_terminal_state(&[seed], &empty_screens, ret)
        .expect("seed flush");
    let baseline = dump_store_state(&store);
    assert_total_bytes_equals_recomputed(&store);

    // 1. Uncommitted transaction dropped between statements rolls back cleanly.
    {
        let tx = store.imm_tx().expect("imm_tx");
        let b1 = make_batch("p-1", 1, 1, 3, vec!["uncommitted-a".into(), "uncommitted-b".into()]);
        apply_batch_tx(&tx, &b1, ret).expect("apply inside uncommitted tx");
        drop(tx);
    }
    assert_eq!(dump_store_state(&store), baseline);
    assert_total_bytes_equals_recomputed(&store);

    // 2. Multi-batch flush whose second batch fails sql_i64 rolls back the first batch too.
    let failing_flush = [
        make_batch("p-1", 1, 0, 3, vec!["rolled-back".into()]),
        make_batch("p-1", u64::MAX, 0, 0, vec!["invalid-epoch".into()]),
    ];
    assert!(
        store
            .flush_staged_terminal_state(&failing_flush, &empty_screens, ret)
            .is_err()
    );
    assert_eq!(dump_store_state(&store), baseline);
    assert_total_bytes_equals_recomputed(&store);

    // 3. Reopen from disk and append normally: incremental total continues accurately.
    drop(store);
    let mut reopened = HubStore::open(&db_path).expect("reopen");
    assert_eq!(dump_store_state(&reopened), baseline);
    let next = make_batch("p-1", 1, 0, 3, vec!["committed-after-abort".into()]);
    reopened
        .flush_staged_terminal_state(&[next], &empty_screens, ret)
        .expect("post-abort flush");
    assert_total_bytes_equals_recomputed(&reopened);
}

fn seed_panel_rows(store: &mut HubStore, panel_id: &str, rows: usize, ret: RetentionPolicy) {
    let empty_screens = HashMap::new();
    let chunk_size = 500usize;
    let mut start = 0u64;
    while usize::try_from(start).unwrap_or(usize::MAX) < rows {
        let remaining = rows.saturating_sub(usize::try_from(start).unwrap_or(rows));
        let count = remaining.min(chunk_size);
        let lines = (0..count)
            .map(|offset| format!("HIST:{:05}", start.saturating_add(offset as u64)))
            .collect();
        let batch = make_batch(panel_id, 1, 0, start, lines);
        store
            .flush_staged_terminal_state(&[batch], &empty_screens, ret)
            .expect("seed chunk");
        start = start.saturating_add(count as u64);
    }
}

#[test]
fn batch_on_24000_row_panel_does_not_scan_all_rows() {
    const FULL_ROWS: usize = 24_000;
    const SMALL_ROWS: usize = 100;

    let dir = tempdir().expect("tempdir");
    let mut inc = open_seeded_store(&dir.path().join("inc.sqlite"), &["p-big", "p-small"]);
    let mut ora = open_seeded_store(&dir.path().join("ora.sqlite"), &["p-big", "p-small"]);
    let ret = RetentionPolicy::default();
    let empty_screens = HashMap::new();

    seed_panel_rows(&mut inc, "p-big", FULL_ROWS, ret);
    seed_panel_rows(&mut ora, "p-big", FULL_ROWS, ret);
    seed_panel_rows(&mut inc, "p-small", SMALL_ROWS, ret);
    seed_panel_rows(&mut ora, "p-small", SMALL_ROWS, ret);
    assert_total_bytes_equals_recomputed(&inc);
    assert_eq!(dump_store_state(&inc), dump_store_state(&ora));

    // Case 1: 1-line append hitting max_lines=24_000 eviction on p-big vs 1-line append on p-small.
    let small_batch = make_batch("p-small", 1, 0, SMALL_ROWS as u64, vec!["HIST:small".into()]);
    let ((), small_inc_stats) = measure_stmt_stats(|| {
        inc.flush_staged_terminal_state(std::slice::from_ref(&small_batch), &empty_screens, ret)
            .expect("small inc");
    });
    let _ = flush_batches_oracle(&mut ora, std::slice::from_ref(&small_batch), ret).expect("small ora");

    let big_line_batch = make_batch("p-big", 1, 0, FULL_ROWS as u64, vec!["HIST:24000".into()]);
    let (ic1, big_inc_stats) = measure_stmt_stats(|| {
        inc.flush_staged_terminal_state(std::slice::from_ref(&big_line_batch), &empty_screens, ret)
    });
    let (oc1, big_ora_stats) =
        measure_stmt_stats(|| flush_batches_oracle(&mut ora, std::slice::from_ref(&big_line_batch), ret));
    assert_matches_oracle(&inc, &ora, ic1, oc1, "24k-line-evict");

    // Sanity-check that the test hook catches the O(N) full-panel scan on main's oracle.
    assert!(
        big_ora_stats.vm_steps > 100_000,
        "expected oracle scan on 24,000 rows to exceed 100,000 VM steps, got {big_ora_stats:?}"
    );
    assert_eq!(
        big_inc_stats.fullscan_steps, 0,
        "incremental batch must not trigger full table scans: {big_inc_stats:?}"
    );
    assert!(
        big_inc_stats.vm_steps < 2_000,
        "incremental 1-line batch on 24,000 rows scanned too many VM steps: {big_inc_stats:?}"
    );
    assert!(
        big_inc_stats.vm_steps <= small_inc_stats.vm_steps.saturating_add(500),
        "24,000-row batch cost ({big_inc_stats:?}) should stay O(log N) relative to 100-row batch ({small_inc_stats:?})"
    );

    // Case 2: 1-line append triggering multi-line byte-budget eviction on the 24,000-row panel.
    // 24,000 lines of 10 bytes = 240,000 bytes; set max_bytes to 240_000 and append a 60-byte line
    // so 6 old lines evict one by one in the byte-retention loop.
    let byte_ret = RetentionPolicy {
        max_lines: FULL_ROWS + 10,
        max_bytes: 240_000,
    };
    let big_byte_batch = make_batch("p-big", 1, 1, (FULL_ROWS + 1) as u64, vec!["X".repeat(60)]);
    let (ic2, byte_inc_stats) = measure_stmt_stats(|| {
        inc.flush_staged_terminal_state(std::slice::from_ref(&big_byte_batch), &empty_screens, byte_ret)
    });
    let (oc2, byte_ora_stats) =
        measure_stmt_stats(|| flush_batches_oracle(&mut ora, std::slice::from_ref(&big_byte_batch), byte_ret));
    assert_matches_oracle(&inc, &ora, ic2, oc2, "24k-byte-evict");
    assert!(
        byte_ora_stats.vm_steps > 300_000,
        "expected oracle byte-eviction scan on 24,000 rows to exceed 300,000 VM steps, got {byte_ora_stats:?}"
    );
    assert_eq!(byte_inc_stats.fullscan_steps, 0);
    assert!(
        byte_inc_stats.vm_steps < 5_000,
        "incremental byte-evicting batch on 24,000 rows scanned too many VM steps: {byte_inc_stats:?}"
    );

    // Case 3: caller-driven base_line_no trim + 1-line append at 24,000 rows.
    let trim_batch = make_batch("p-big", 1, 12, (FULL_ROWS + 2) as u64, vec!["trimmed".into()]);
    let (ic3, trim_inc_stats) =
        measure_stmt_stats(|| inc.flush_staged_terminal_state(std::slice::from_ref(&trim_batch), &empty_screens, ret));
    let (oc3, _) = measure_stmt_stats(|| flush_batches_oracle(&mut ora, std::slice::from_ref(&trim_batch), ret));
    assert_matches_oracle(&inc, &ora, ic3, oc3, "24k-trim");
    assert_eq!(trim_inc_stats.fullscan_steps, 0);
    assert!(
        trim_inc_stats.vm_steps < 2_000,
        "incremental trim batch on 24,000 rows scanned too many VM steps: {trim_inc_stats:?}"
    );
}

#[derive(Clone, Debug)]
enum BatchStartKind {
    Contiguous,
    Overlap(u8),
    FullDuplicate,
    Gap(u8),
}

#[derive(Clone, Debug)]
enum PropOp {
    Append {
        panel_idx: usize,
        epoch_delta: i8,
        trim_delta: u8,
        start_kind: BatchStartKind,
        lines: Vec<String>,
    },
    TrimOnly {
        panel_idx: usize,
        trim_delta: u8,
    },
    MultiFlush {
        first_panel: usize,
        second_panel: usize,
        first_lines: Vec<String>,
        second_lines: Vec<String>,
    },
    TogglePanelTwo,
    ReopenDisk,
    AbortTx {
        panel_idx: usize,
        lines: Vec<String>,
    },
}

fn arb_line() -> impl Strategy<Value = String> {
    prop_oneof![
        Just(String::new()),
        "[a-z0-9]{1,36}",
        "[a-z]{1,12}".prop_map(|s| format!("\x1b[32m{s}\x1b[0m")),
        "[a-z]{1,8}".prop_map(|s| format!("\x1b]0;hdr\x07{s}æøå")),
    ]
}

fn arb_op() -> impl Strategy<Value = PropOp> {
    let start_kind = prop_oneof![
        5 => Just(BatchStartKind::Contiguous),
        2 => (1u8..=4).prop_map(BatchStartKind::Overlap),
        1 => Just(BatchStartKind::FullDuplicate),
        1 => (1u8..=5).prop_map(BatchStartKind::Gap),
    ];
    prop_oneof![
        8 => (
            0usize..=1,
            prop_oneof![7 => Just(0i8), 2 => Just(1i8), 1 => Just(-1i8)],
            prop_oneof![6 => Just(0u8), 3 => 1u8..=4, 1 => 5u8..=15],
            start_kind,
            proptest::collection::vec(arb_line(), 0..=6),
        ).prop_map(|(panel_idx, epoch_delta, trim_delta, start_kind, lines)| PropOp::Append {
            panel_idx,
            epoch_delta,
            trim_delta,
            start_kind,
            lines,
        }),
        2 => (0usize..=1, 1u8..=12).prop_map(|(panel_idx, trim_delta)| PropOp::TrimOnly {
            panel_idx,
            trim_delta,
        }),
        2 => (
            0usize..=1,
            0usize..=1,
            proptest::collection::vec(arb_line(), 1..=4),
            proptest::collection::vec(arb_line(), 1..=4),
        ).prop_map(|(first_panel, second_panel, first_lines, second_lines)| PropOp::MultiFlush {
            first_panel,
            second_panel,
            first_lines,
            second_lines,
        }),
        1 => Just(PropOp::TogglePanelTwo),
        1 => Just(PropOp::ReopenDisk),
        1 => (0usize..=1, proptest::collection::vec(arb_line(), 1..=4)).prop_map(|(panel_idx, lines)| PropOp::AbortTx {
            panel_idx,
            lines,
        }),
    ]
}

fn panel_id_for(idx: usize) -> &'static str {
    if idx == 0 { "p-1" } else { "p-2" }
}

fn build_batch_from_state(
    store: &HubStore,
    panel_id: &str,
    epoch_delta: i8,
    trim_delta: u8,
    start_kind: &BatchStartKind,
    lines: Vec<String>,
) -> LineLogBatch {
    let meta = read_log_meta(&store.conn, "node-a", panel_id)
        .expect("read meta")
        .unwrap_or_default();
    let cur_ep = meta.epoch.max(1);
    let epoch = match epoch_delta {
        d if d > 0 => cur_ep.saturating_add(1),
        d if d < 0 => cur_ep.saturating_sub(1),
        _ => cur_ep,
    };
    let base = meta.base_line_no.saturating_add(u64::from(trim_delta));
    let eff_tail = if epoch > meta.epoch {
        base
    } else {
        meta.tail_line_no.max(base)
    };
    let start = match *start_kind {
        BatchStartKind::Contiguous => eff_tail,
        BatchStartKind::Overlap(back) => eff_tail.saturating_sub(u64::from(back)),
        BatchStartKind::FullDuplicate => eff_tail.saturating_sub(lines.len() as u64 + 1),
        BatchStartKind::Gap(ahead) => eff_tail.saturating_add(u64::from(ahead)),
    };
    make_batch(panel_id, epoch, base, start, lines)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn incremental_total_bytes_matches_sum_and_oracle_across_random_sequences(
        max_lines in 1usize..=10,
        max_bytes in 16usize..=220,
        ops in proptest::collection::vec(arb_op(), 1..=40),
    ) {
        let dir = tempdir().expect("tempdir");
        let inc_path = dir.path().join("inc.sqlite");
        let ora_path = dir.path().join("ora.sqlite");
        let mut inc = open_seeded_store(&inc_path, &["p-1", "p-2"]);
        let mut ora = open_seeded_store(&ora_path, &["p-1", "p-2"]);
        let ret = RetentionPolicy { max_lines, max_bytes };
        let empty_screens = HashMap::new();
        let mut has_p2 = true;
        let mut catalog_rev = 1u64;

        for (step, op) in ops.into_iter().enumerate() {
            match op {
                PropOp::Append {
                    panel_idx,
                    epoch_delta,
                    trim_delta,
                    start_kind,
                    lines,
                } => {
                    let batch = build_batch_from_state(
                        &inc,
                        panel_id_for(panel_idx),
                        epoch_delta,
                        trim_delta,
                        &start_kind,
                        lines,
                    );
                    let ic = inc.flush_staged_terminal_state(std::slice::from_ref(&batch), &empty_screens, ret);
                    let oc = flush_batches_oracle(&mut ora, std::slice::from_ref(&batch), ret);
                    assert_matches_oracle(&inc, &ora, ic, oc, &format!("step {step} append"));
                }
                PropOp::TrimOnly { panel_idx, trim_delta } => {
                    let batch = build_batch_from_state(
                        &inc,
                        panel_id_for(panel_idx),
                        0,
                        trim_delta,
                        &BatchStartKind::Contiguous,
                        Vec::new(),
                    );
                    let ic = inc.flush_staged_terminal_state(std::slice::from_ref(&batch), &empty_screens, ret);
                    let oc = flush_batches_oracle(&mut ora, std::slice::from_ref(&batch), ret);
                    assert_matches_oracle(&inc, &ora, ic, oc, &format!("step {step} trim"));
                }
                PropOp::MultiFlush {
                    first_panel,
                    second_panel,
                    first_lines,
                    second_lines,
                } => {
                    let p1 = panel_id_for(first_panel);
                    let p2 = panel_id_for(second_panel);
                    let b1 = build_batch_from_state(&inc, p1, 0, 0, &BatchStartKind::Contiguous, first_lines);
                    let b2 = if p1 == p2 {
                        make_batch(
                            p2,
                            b1.epoch,
                            b1.base_line_no,
                            b1.start_line_no.saturating_add(b1.lines.len() as u64),
                            second_lines,
                        )
                    } else {
                        build_batch_from_state(&inc, p2, 0, 0, &BatchStartKind::Contiguous, second_lines)
                    };
                    let batches = [b1, b2];
                    let ic = inc.flush_staged_terminal_state(&batches, &empty_screens, ret);
                    let oc = flush_batches_oracle(&mut ora, &batches, ret);
                    assert_matches_oracle(&inc, &ora, ic, oc, &format!("step {step} multi"));
                }
                PropOp::TogglePanelTwo => {
                    has_p2 = !has_p2;
                    catalog_rev = catalog_rev.saturating_add(1);
                    let list: &[&str] = if has_p2 { &["p-1", "p-2"] } else { &["p-1"] };
                    publish_panels(&mut inc, catalog_rev, list);
                    publish_panels(&mut ora, catalog_rev, list);
                    assert_total_bytes_equals_recomputed(&inc);
                    prop_assert_eq!(dump_store_state(&inc), dump_store_state(&ora));
                }
                PropOp::ReopenDisk => {
                    drop(inc);
                    drop(ora);
                    inc = HubStore::open(&inc_path).expect("reopen inc");
                    ora = HubStore::open(&ora_path).expect("reopen ora");
                    assert_total_bytes_equals_recomputed(&inc);
                    prop_assert_eq!(dump_store_state(&inc), dump_store_state(&ora));
                }
                PropOp::AbortTx { panel_idx, lines } => {
                    let b1 = build_batch_from_state(
                        &inc,
                        panel_id_for(panel_idx),
                        0,
                        0,
                        &BatchStartKind::Contiguous,
                        lines,
                    );
                    let before = dump_store_state(&inc);
                    {
                        let tx = inc.imm_tx().expect("imm_tx");
                        let _ = apply_batch_tx(&tx, &b1, ret).expect("apply in aborted tx");
                        drop(tx);
                    }
                    assert_total_bytes_equals_recomputed(&inc);
                    prop_assert_eq!(dump_store_state(&inc), before);
                    prop_assert_eq!(dump_store_state(&inc), dump_store_state(&ora));
                }
            }
        }
    }
}

/// The lines of each batch, the revision of the screen that came with it, and the end.
fn catch_up_in_batches(store: &HubStore, max_chunk: usize) -> Vec<(usize, Option<u64>)> {
    let mut cursor = PanelSyncCursor {
        node_id: "node-a".into(),
        panel_id: "p-1".into(),
        ..Default::default()
    };
    let mut steps = Vec::new();
    loop {
        let (batches, screen, next) = store.catch_up_from_store(&cursor, max_chunk, true).expect("catch up");
        if batches.is_empty() && screen.is_none() {
            return steps;
        }
        let lines = batches.iter().map(|batch| batch.lines.len()).sum();
        steps.push((lines, screen.map(|screen| screen.screen_rev)));
        cursor = next;
    }
}

#[test]
fn a_catch_up_batch_holds_48_kib_of_text_and_the_screen_waits_for_the_last_line() {
    let dir = tempdir().expect("tempdir");
    let mut store = open_seeded_store(&dir.path().join("hub.sqlite"), &["p-1"]);
    let mut lines = vec!["x".repeat(1024); 150];
    lines.push("last".into());
    let batch = make_batch("p-1", 1, 0, 0, lines);
    let screen = ScreenSnapshot {
        node_id: "node-a".into(),
        panel_id: "p-1".into(),
        epoch: 1,
        screen_rev: 9,
        tail_line_no: 151,
        rows: 24,
        cols: 80,
        lines: svec(&["$"]),
        ..ScreenSnapshot::default()
    };
    let screens = HashMap::from([(("node-a".into(), "p-1".into()), screen)]);
    store
        .flush_staged_terminal_state(&[batch], &screens, RetentionPolicy::default())
        .expect("flush");

    assert_eq!(
        catch_up_in_batches(&store, 512),
        [(48, None), (48, None), (48, None), (7, Some(9))]
    );
    // The screen does not wait for a history that needs more than one full batch of lines.
    assert_eq!(catch_up_in_batches(&store, 100)[0], (48, Some(9)));

    // The client learns about a new epoch from one empty batch when the epoch has no lines yet.
    let new_epoch = make_batch("p-1", 2, 0, 0, Vec::new());
    store
        .flush_staged_terminal_state(
            std::slice::from_ref(&new_epoch),
            &HashMap::new(),
            RetentionPolicy::default(),
        )
        .expect("flush");
    let end = PanelSyncCursor {
        node_id: "node-a".into(),
        panel_id: "p-1".into(),
        epoch: 1,
        acked_line_no: 151,
        known_screen_rev: 9,
        ..Default::default()
    };
    let (batches, _, next) = store.catch_up_from_store(&end, 512, true).expect("catch up");
    assert_eq!(batches, [new_epoch]);
    assert_eq!((next.epoch, next.acked_line_no), (2, 0));
}

#[test]
fn a_line_above_the_batch_limit_is_a_batch_of_its_own() {
    let dir = tempdir().expect("tempdir");
    let mut store = open_seeded_store(&dir.path().join("hub.sqlite"), &["p-1"]);
    let batch = make_batch("p-1", 1, 0, 0, svec(&["aa", "bb", "cccccc", "d", "eee"]));
    store
        .flush_staged_terminal_state(&[batch], &HashMap::new(), RetentionPolicy::default())
        .expect("flush");
    let batch_from =
        |line: i64| read_lines(&store.conn, SQL_LINES_ASC, params!["node-a", "p-1", 1, line, 512], 4).expect("read");
    assert_eq!(batch_from(0), ["aa", "bb"]);
    assert_eq!(batch_from(2), ["cccccc"]);
    assert_eq!(batch_from(3), ["d", "eee"]);
}
