//! Codex helper lookup from the read-only SQLite state database.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};

use rusqlite::{Connection, params};

use crate::local_store::{codex_db_path_in, open_read_only_sqlite};

use super::super::repository::MAX_JSONL_SCAN_BYTES;
use super::super::tokens::TokenTotals;
#[cfg(test)]
use super::codex_base::BaseScanCounters;
use super::codex_base::{BaseLookupOutcome, CodexBaseState};
use super::scan::{FileStamp, MAX_SUBAGENT_DIR_DEPTH, MAX_SUBAGENT_FILES, current_uid, is_same_user};
use super::{
    HelperState, SessionHelper, SessionHelpers, build_session_helpers, pick_helper_name, sanitize_helper_model,
    sanitize_helper_name,
};

/// Window during which a Codex helper with a live parent counts as running.
pub(super) const CODEX_RUNNING_WINDOW_MS: u64 = 10 * 60 * 1000;

#[derive(Clone, Debug)]
struct CachedCodexHelperRow {
    raw_id: String,
    id: String,
    name: String,
    kind: String,
    model: Option<String>,
    started_at_ms: Option<u64>,
    last_activity_ms: u64,
    tokens_used: Option<u64>,
    rollout_path: Option<String>,
}

#[derive(Clone, Debug)]
enum CachedCodexHelpers {
    Known {
        rows: Vec<CachedCodexHelperRow>,
        complete: bool,
    },
    NotKnown,
}

type DbStamp = (Option<FileStamp>, Option<FileStamp>);

/// Worker-side cache of Codex helper rows keyed by database + WAL stat stamps, plus per-helper
/// rollout base scan state kept across database updates.
#[derive(Default)]
pub(super) struct CodexHelpersCache {
    db_stamp: Option<DbStamp>,
    sessions: HashMap<String, CachedCodexHelpers>,
    bases: HashMap<String, CodexBaseState>,
}

/// Parameters for one Codex helper lookup against a SQLite store path.
#[derive(Clone, Copy)]
pub(super) struct CodexLookupContext<'a> {
    pub(super) session_id: &'a str,
    pub(super) parent_lives: bool,
    pub(super) now_ms: u64,
    pub(super) expected_uid: u32,
    pub(super) session_scan_budget: u64,
    #[cfg(test)]
    pub(super) open_count: Option<&'a AtomicUsize>,
    #[cfg(test)]
    pub(super) base_counters: Option<&'a BaseScanCounters>,
}

impl CodexHelpersCache {
    pub(super) fn resolve(
        &mut self,
        home: &Path,
        session_id: &str,
        parent_lives: bool,
        now_ms: u64,
    ) -> Option<SessionHelpers> {
        let db_path = codex_db_path_in(&home.join(".codex"))?;
        self.resolve_db_path(
            &db_path,
            CodexLookupContext {
                session_id,
                parent_lives,
                now_ms,
                expected_uid: current_uid(),
                session_scan_budget: MAX_JSONL_SCAN_BYTES,
                #[cfg(test)]
                open_count: None,
                #[cfg(test)]
                base_counters: None,
            },
        )
    }

    pub(super) fn resolve_db_path(&mut self, db_path: &Path, ctx: CodexLookupContext<'_>) -> Option<SessionHelpers> {
        let codex_dir = db_path.parent()?;
        let stamp = codex_db_stamp(db_path, ctx.expected_uid)?;
        if self.db_stamp != Some(stamp) {
            self.sessions.clear();
            self.db_stamp = Some(stamp);
        }
        if !self.sessions.contains_key(ctx.session_id) {
            #[cfg(test)]
            let loaded = load_codex_helpers(db_path, ctx.session_id, ctx.open_count);
            #[cfg(not(test))]
            let loaded = load_codex_helpers(db_path, ctx.session_id);
            self.sessions.insert(ctx.session_id.to_owned(), loaded);
        }
        let (rows, db_complete) = match self.sessions.get(ctx.session_id)? {
            CachedCodexHelpers::NotKnown => return None,
            CachedCodexHelpers::Known { rows, complete } => (rows, *complete),
        };

        // Scan running and unknown helpers before ended ones, newest ended first, within one
        // shared per-session byte budget.
        let mut ordered: Vec<(usize, HelperState)> = rows
            .iter()
            .enumerate()
            .map(|(idx, row)| {
                (
                    idx,
                    classify_codex_helper(ctx.parent_lives, row.last_activity_ms, ctx.now_ms),
                )
            })
            .collect();
        ordered.sort_unstable_by(|&(idx_a, state_a), &(idx_b, state_b)| {
            state_scan_priority(state_a)
                .cmp(&state_scan_priority(state_b))
                .then_with(|| rows[idx_b].last_activity_ms.cmp(&rows[idx_a].last_activity_ms))
                .then_with(|| rows[idx_a].id.cmp(&rows[idx_b].id))
        });

        let mut remaining_budget = ctx.session_scan_budget;
        let mut all_bases_resolved = true;
        let mut helpers = Vec::with_capacity(rows.len());
        for (idx, state) in ordered {
            let row = &rows[idx];
            let tokens = match (row.tokens_used, row.rollout_path.as_deref()) {
                (Some(tokens_used), Some(raw_path)) => {
                    let base_state = self.bases.entry(row.raw_id.clone()).or_default();
                    #[cfg(test)]
                    let outcome = base_state.resolve(
                        codex_dir,
                        raw_path,
                        ctx.expected_uid,
                        &mut remaining_budget,
                        ctx.base_counters,
                    );
                    #[cfg(not(test))]
                    let outcome = base_state.resolve(codex_dir, raw_path, ctx.expected_uid, &mut remaining_budget);
                    match outcome {
                        BaseLookupOutcome::Known(base) => tokens_used.checked_sub(base).map(|input| TokenTotals {
                            input,
                            ..TokenTotals::ZERO
                        }),
                        BaseLookupOutcome::UnknownAtEof => None,
                        BaseLookupOutcome::WaitingForBudget => {
                            all_bases_resolved = false;
                            None
                        }
                    }
                }
                _ => None,
            };

            helpers.push(SessionHelper {
                id: row.id.clone(),
                name: row.name.clone(),
                kind: row.kind.clone(),
                model: row.model.clone(),
                state,
                started_at_ms: row.started_at_ms,
                last_activity_ms: row.last_activity_ms,
                tokens,
            });
        }

        Some(build_session_helpers(helpers, db_complete && all_bases_resolved))
    }

    pub(super) fn retain(&mut self, active_ids: &HashSet<&str>) {
        self.sessions.retain(|id, _| active_ids.contains(id.as_str()));
        let live_helpers: HashSet<&str> = self
            .sessions
            .values()
            .filter_map(|cached| match cached {
                CachedCodexHelpers::Known { rows, .. } => Some(rows.iter().map(|row| row.raw_id.as_str())),
                CachedCodexHelpers::NotKnown => None,
            })
            .flatten()
            .collect();
        self.bases.retain(|id, _| live_helpers.contains(id.as_str()));
    }
}

const fn state_scan_priority(state: HelperState) -> u8 {
    match state {
        HelperState::Running => 0,
        HelperState::Unknown => 1,
        HelperState::Ended => 2,
    }
}

pub(super) fn classify_codex_helper(parent_lives: bool, updated_at_ms: u64, now_ms: u64) -> HelperState {
    if parent_lives && now_ms.saturating_sub(updated_at_ms) <= CODEX_RUNNING_WINDOW_MS {
        HelperState::Running
    } else {
        HelperState::Ended
    }
}

fn codex_db_stamp(db_path: &Path, expected_uid: u32) -> Option<DbStamp> {
    let db_meta = fs::symlink_metadata(db_path).ok()?;
    if !db_meta.file_type().is_file() || !is_same_user(&db_meta, expected_uid) {
        return None;
    }
    let mut wal_os = db_path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let wal_stamp = fs::symlink_metadata(Path::new(&wal_os))
        .ok()
        .filter(|meta| meta.file_type().is_file() && is_same_user(meta, expected_uid))
        .map(|meta| FileStamp::of(&meta));
    Some((Some(FileStamp::of(&db_meta)), wal_stamp))
}

fn load_codex_helpers(
    db_path: &Path,
    parent_thread_id: &str,
    #[cfg(test)] open_count: Option<&AtomicUsize>,
) -> CachedCodexHelpers {
    #[cfg(test)]
    if let Some(counter) = open_count {
        counter.fetch_add(1, Ordering::Relaxed);
    }
    let Ok(connection) = open_read_only_sqlite(db_path) else {
        return CachedCodexHelpers::NotKnown;
    };
    if !table_exists(&connection, "thread_spawn_edges") || !table_exists(&connection, "threads") {
        return CachedCodexHelpers::NotKnown;
    }
    let cols = table_columns(&connection, "threads");
    if !cols.contains("id") {
        return CachedCodexHelpers::NotKnown;
    }
    let updated_expr = match (cols.contains("updated_at_ms"), cols.contains("updated_at")) {
        (true, true) => "COALESCE(t.updated_at_ms, t.updated_at * 1000)",
        (true, false) => "t.updated_at_ms",
        (false, true) => "t.updated_at * 1000",
        (false, false) => return CachedCodexHelpers::NotKnown,
    };
    let created_expr = match (cols.contains("created_at_ms"), cols.contains("created_at")) {
        (true, true) => "COALESCE(t.created_at_ms, t.created_at * 1000)",
        (true, false) => "t.created_at_ms",
        (false, true) => "t.created_at * 1000",
        (false, false) => "NULL",
    };
    let col = |name: &'static str| {
        if cols.contains(name) {
            format!("t.{name}")
        } else {
            "NULL".to_owned()
        }
    };
    let sql = format!(
        "WITH RECURSIVE descendants(child_id, depth) AS ( \
            SELECT child_thread_id, 1 \
            FROM thread_spawn_edges \
            WHERE parent_thread_id = ?1 AND child_thread_id != ?1 \
            UNION \
            SELECT e.child_thread_id, d.depth + 1 \
            FROM thread_spawn_edges e \
            JOIN descendants d ON e.parent_thread_id = d.child_id \
            WHERE d.depth < ?2 AND e.child_thread_id != ?1 \
        ) \
        SELECT DISTINCT t.id, {nick}, {role}, {model}, {updated}, {created}, {tokens}, {rollout} \
        FROM descendants d \
        JOIN threads t ON t.id = d.child_id \
        ORDER BY {updated} DESC \
        LIMIT ?3",
        nick = col("agent_nickname"),
        role = col("agent_role"),
        model = col("model"),
        updated = updated_expr,
        created = created_expr,
        tokens = col("tokens_used"),
        rollout = col("rollout_path"),
    );
    let Ok(mut stmt) = connection.prepare(&sql) else {
        return CachedCodexHelpers::NotKnown;
    };
    let max_depth = i64::try_from(MAX_SUBAGENT_DIR_DEPTH).unwrap_or(3);
    let row_limit = i64::try_from(MAX_SUBAGENT_FILES + 1).unwrap_or(2_001);
    let Ok(mut query_rows) = stmt.query(params![parent_thread_id, max_depth, row_limit]) else {
        return CachedCodexHelpers::NotKnown;
    };

    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    let mut truncated = false;
    loop {
        match query_rows.next() {
            Ok(Some(row)) => {
                if rows.len() >= MAX_SUBAGENT_FILES {
                    truncated = true;
                    break;
                }
                if let Some(decoded) = decode_codex_helper_row(row, &mut seen) {
                    rows.push(decoded);
                }
            }
            Ok(None) => break,
            Err(_) => return CachedCodexHelpers::NotKnown,
        }
    }

    CachedCodexHelpers::Known {
        rows,
        complete: !truncated,
    }
}

fn decode_codex_helper_row(row: &rusqlite::Row<'_>, seen: &mut HashSet<String>) -> Option<CachedCodexHelperRow> {
    let raw_id = row.get::<_, String>(0).ok()?;
    if raw_id.is_empty() || !seen.insert(raw_id.clone()) {
        return None;
    }
    let nickname = row.get::<_, String>(1).ok();
    let role = row.get::<_, String>(2).ok();
    let model = row
        .get::<_, String>(3)
        .ok()
        .and_then(|value| sanitize_helper_model(&value));
    let last_activity_ms = row
        .get::<_, i64>(4)
        .ok()
        .and_then(|value| u64::try_from(value).ok())
        .unwrap_or(0);
    let started_at_ms = row
        .get::<_, i64>(5)
        .ok()
        .and_then(|value| u64::try_from(value).ok())
        .filter(|value| *value > 0);
    let tokens_used = row.get::<_, i64>(6).ok().and_then(|value| u64::try_from(value).ok());
    let rollout_path = row.get::<_, String>(7).ok().filter(|value| !value.is_empty());

    let id = sanitize_helper_name(&raw_id);
    let name = pick_helper_name(&[nickname.as_deref(), role.as_deref()], &id);
    let kind = role.as_deref().map(sanitize_helper_name).unwrap_or_default();
    Some(CachedCodexHelperRow {
        raw_id,
        id,
        name,
        kind,
        model,
        started_at_ms,
        last_activity_ms,
        tokens_used,
        rollout_path,
    })
}

fn table_exists(connection: &Connection, table_name: &str) -> bool {
    connection
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            params![table_name],
            |_| Ok(()),
        )
        .is_ok()
}

fn table_columns(connection: &Connection, table_name: &str) -> HashSet<String> {
    let sql = format!("PRAGMA table_info({table_name})");
    let Ok(mut stmt) = connection.prepare(&sql) else {
        return HashSet::new();
    };
    let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(1)) else {
        return HashSet::new();
    };
    rows.flatten().collect()
}
