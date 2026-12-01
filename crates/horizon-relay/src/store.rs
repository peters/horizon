use std::collections::HashSet;
use std::path::Path;

use horizon_sync_protocol::{
    MAX_RETENTION_EVENTS, MAX_SYNC_TOTAL_PANELS, SyncBrowserFrame, SyncEvent, SyncEventPayload, SyncTerminalContent,
    SyncWorkspace, apply_terminal_delta, sanitize_and_cap_scrollback, validate_and_sanitize_event_payload,
};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{RelayError, Result};

/// Maximum number of retained events replayed incrementally before falling back
/// to a deduplicated full snapshot (`< OUTBOUND_QUEUE_CAPACITY`).
pub const MAX_INCREMENTAL_CATCHUP_EVENTS: u64 = 256;
/// Maximum serialized JSON payload bytes replayed incrementally before falling
/// back to a deduplicated full snapshot.
pub const MAX_INCREMENTAL_CATCHUP_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Debug)]
pub enum CatchUp {
    Snapshot {
        seq: u64,
        workspaces: Vec<SyncWorkspace>,
        terminals: Vec<SyncTerminalContent>,
        browser_frames: Vec<SyncBrowserFrame>,
    },
    Events(Vec<SyncEvent>),
}

pub struct RelayStore {
    conn: Connection,
}

impl RelayStore {
    /// Open or initialize the SQLite relay store at `path` with private permissions.
    ///
    /// # Errors
    /// Returns an error if `path` is a symlink or if SQLite cannot open or initialize the schema.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            if let Ok(meta) = std::fs::symlink_metadata(parent)
                && meta.file_type().is_symlink()
            {
                return Err(RelayError::Config(format!(
                    "refusing symlinked relay database parent '{}'",
                    parent.display()
                )));
            }
            std::fs::create_dir_all(parent)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
            }
        }
        if let Ok(meta) = std::fs::symlink_metadata(path)
            && meta.file_type().is_symlink()
        {
            return Err(RelayError::Config(format!(
                "refusing symlinked relay database '{}'",
                path.display()
            )));
        }

        let conn = Connection::open(path)?;
        #[cfg(unix)]
        if path.exists() {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        let store = Self { conn };
        store.init_schema()?;
        Ok(store)
    }

    fn init_schema(&self) -> Result<()> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS board_state (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                workspaces_json TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS terminal_state (
                panel_id TEXT PRIMARY KEY,
                rev INTEGER NOT NULL,
                lines_json TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS browser_state (
                panel_id TEXT PRIMARY KEY,
                rev INTEGER NOT NULL,
                width INTEGER NOT NULL,
                height INTEGER NOT NULL,
                png_b64 TEXT NOT NULL,
                url TEXT NOT NULL,
                title TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS sync_events (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                payload_json TEXT NOT NULL
            );",
        )?;
        Ok(())
    }

    /// Return the latest committed event sequence number (`0` when empty).
    ///
    /// # Errors
    /// Returns an error if SQLite query execution fails.
    pub fn latest_seq(&self) -> Result<u64> {
        let max_seq: Option<i64> = self
            .conn
            .query_row("SELECT MAX(seq) FROM sync_events", [], |row| row.get(0))?;
        Ok(max_seq.and_then(|v| u64::try_from(v).ok()).unwrap_or(0))
    }

    /// Validate, sanitize, and apply a batch of host updates atomically, returning assigned `SyncEvent`s.
    ///
    /// # Errors
    /// Returns an error if payload validation, persistence, or JSON serialization fails.
    pub fn apply_updates(&mut self, updates: Vec<SyncEventPayload>) -> Result<Vec<SyncEvent>> {
        if updates.is_empty() {
            return Ok(Vec::new());
        }
        let mut validated = Vec::with_capacity(updates.len());
        for payload in updates {
            validated.push(validate_and_sanitize_event_payload(payload)?);
        }

        let tx = self.conn.transaction()?;
        let mut assigned = Vec::with_capacity(validated.len());

        for payload in validated {
            apply_single_payload(&tx, &payload)?;
            let payload_json = serde_json::to_string(&payload)?;
            tx.execute(
                "INSERT INTO sync_events (payload_json) VALUES (?1)",
                params![payload_json],
            )?;
            let seq = u64::try_from(tx.last_insert_rowid()).unwrap_or(0);
            assigned.push(SyncEvent { seq, payload });
        }

        let max_seq: Option<i64> = tx.query_row("SELECT MAX(seq) FROM sync_events", [], |row| row.get(0))?;
        if let Some(max_seq) = max_seq {
            let retention = i64::try_from(MAX_RETENTION_EVENTS).unwrap_or(2_000);
            let cutoff = max_seq.saturating_sub(retention);
            if cutoff > 0 {
                tx.execute("DELETE FROM sync_events WHERE seq <= ?1", params![cutoff])?;
            }
        }

        tx.commit()?;
        Ok(assigned)
    }

    /// Compute either an incremental event slice (`since_seq > 0` and still retained
    /// within [`MAX_INCREMENTAL_CATCHUP_EVENTS`] and [`MAX_INCREMENTAL_CATCHUP_BYTES`])
    /// or a full snapshot including scrollback and latest browser frames.
    ///
    /// # Errors
    /// Returns an error if reading SQLite state or decoding JSON fails.
    pub fn catch_up(&self, since_seq: u64) -> Result<CatchUp> {
        let latest = self.latest_seq()?;
        if let Some(events) = self.read_incremental_events(since_seq, latest)? {
            return Ok(CatchUp::Events(events));
        }
        self.read_full_snapshot(latest)
    }

    /// Read the deduplicated full snapshot at the current `latest_seq`.
    ///
    /// # Errors
    /// Returns an error if reading SQLite state or decoding JSON fails.
    pub fn full_snapshot(&self) -> Result<CatchUp> {
        let latest = self.latest_seq()?;
        self.read_full_snapshot(latest)
    }

    fn read_incremental_events(&self, since_seq: u64, latest: u64) -> Result<Option<Vec<SyncEvent>>> {
        if since_seq == 0 || since_seq > latest {
            return Ok(None);
        }
        if latest.saturating_sub(since_seq) > MAX_INCREMENTAL_CATCHUP_EVENTS {
            return Ok(None);
        }
        let min_seq: Option<i64> = self
            .conn
            .query_row("SELECT MIN(seq) FROM sync_events", [], |row| row.get(0))?;
        let Some(min_seq) = min_seq.and_then(|v| u64::try_from(v).ok()) else {
            return Ok(None);
        };
        if since_seq.saturating_add(1) < min_seq {
            return Ok(None);
        }
        let since_i64 = i64::try_from(since_seq).unwrap_or(i64::MAX);
        let (event_count, payload_bytes): (i64, i64) = self.conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(LENGTH(payload_json)), 0) FROM sync_events WHERE seq > ?1",
            params![since_i64],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let event_count = u64::try_from(event_count).unwrap_or(u64::MAX);
        let payload_bytes = u64::try_from(payload_bytes).unwrap_or(u64::MAX);
        if event_count > MAX_INCREMENTAL_CATCHUP_EVENTS || payload_bytes > MAX_INCREMENTAL_CATCHUP_BYTES {
            return Ok(None);
        }
        let mut stmt = self
            .conn
            .prepare("SELECT seq, payload_json FROM sync_events WHERE seq > ?1 ORDER BY seq ASC")?;
        let rows = stmt.query_map(params![since_i64], |row| {
            let seq_raw: i64 = row.get(0)?;
            let json: String = row.get(1)?;
            Ok((seq_raw, json))
        })?;
        let mut events = Vec::new();
        for row in rows {
            let (seq_raw, json) = row?;
            let seq = u64::try_from(seq_raw).unwrap_or(0);
            let payload: SyncEventPayload = serde_json::from_str(&json)?;
            events.push(SyncEvent { seq, payload });
        }
        Ok(Some(events))
    }

    fn read_full_snapshot(&self, latest: u64) -> Result<CatchUp> {
        let workspaces_json: Option<String> = self
            .conn
            .query_row("SELECT workspaces_json FROM board_state WHERE id = 1", [], |row| {
                row.get(0)
            })
            .optional()?;
        let workspaces: Vec<SyncWorkspace> = match workspaces_json {
            Some(json) => serde_json::from_str(&json)?,
            None => Vec::new(),
        };

        let active_panels: HashSet<&str> = workspaces
            .iter()
            .flat_map(|ws| ws.panels.iter().map(|p| p.id.as_str()))
            .collect();

        let terminals = self.load_snapshot_terminals(&workspaces, &active_panels)?;
        let browser_frames = self.load_snapshot_browsers(&workspaces, &active_panels)?;

        Ok(CatchUp::Snapshot {
            seq: latest,
            workspaces,
            terminals,
            browser_frames,
        })
    }

    fn load_snapshot_terminals(
        &self,
        workspaces: &[SyncWorkspace],
        active_panels: &HashSet<&str>,
    ) -> Result<Vec<SyncTerminalContent>> {
        let mut term_stmt = self
            .conn
            .prepare("SELECT panel_id, rev, lines_json FROM terminal_state ORDER BY panel_id ASC")?;
        let term_rows = term_stmt.query_map([], |row| {
            let panel_id: String = row.get(0)?;
            let rev_raw: i64 = row.get(1)?;
            let lines_json: String = row.get(2)?;
            Ok((panel_id, rev_raw, lines_json))
        })?;
        let mut terminals = Vec::new();
        for row in term_rows {
            let (panel_id, rev_raw, lines_json) = row?;
            if !workspaces.is_empty() && !active_panels.contains(panel_id.as_str()) {
                continue;
            }
            let lines: Vec<String> = serde_json::from_str(&lines_json)?;
            terminals.push(SyncTerminalContent {
                panel_id,
                rev: u64::try_from(rev_raw).unwrap_or(0),
                lines: sanitize_and_cap_scrollback(lines),
            });
        }
        Ok(terminals)
    }

    fn load_snapshot_browsers(
        &self,
        workspaces: &[SyncWorkspace],
        active_panels: &HashSet<&str>,
    ) -> Result<Vec<SyncBrowserFrame>> {
        let mut browser_stmt = self.conn.prepare(
            "SELECT panel_id, rev, width, height, png_b64, url, title FROM browser_state ORDER BY panel_id ASC",
        )?;
        let browser_rows = browser_stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, u32>(2)?,
                row.get::<_, u32>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
            ))
        })?;
        let mut browser_frames = Vec::new();
        for row in browser_rows {
            let (panel_id, rev_raw, width, height, png_b64, url, title) = row?;
            if !workspaces.is_empty() && !active_panels.contains(panel_id.as_str()) {
                continue;
            }
            browser_frames.push(SyncBrowserFrame {
                panel_id,
                rev: u64::try_from(rev_raw).unwrap_or(0),
                width,
                height,
                png_b64,
                url,
                title,
            });
        }
        Ok(browser_frames)
    }
}

fn apply_single_payload(tx: &rusqlite::Transaction<'_>, payload: &SyncEventPayload) -> Result<()> {
    match payload {
        SyncEventPayload::BoardUpdated { workspaces } => {
            let json = serde_json::to_string(workspaces)?;
            tx.execute(
                "INSERT INTO board_state (id, workspaces_json) VALUES (1, ?1)
                 ON CONFLICT(id) DO UPDATE SET workspaces_json = excluded.workspaces_json",
                params![json],
            )?;
            prune_orphan_panels(tx, workspaces)?;
        }
        SyncEventPayload::TerminalFull { content } => {
            let capped = sanitize_and_cap_scrollback(content.lines.clone());
            let json = serde_json::to_string(&capped)?;
            let rev_i64 = i64::try_from(content.rev).unwrap_or(i64::MAX);
            tx.execute(
                "INSERT INTO terminal_state (panel_id, rev, lines_json) VALUES (?1, ?2, ?3)
                 ON CONFLICT(panel_id) DO UPDATE SET rev = excluded.rev, lines_json = excluded.lines_json",
                params![content.panel_id, rev_i64, json],
            )?;
            cap_panel_table_rows(tx, "terminal_state")?;
        }
        SyncEventPayload::TerminalDelta { delta } => {
            let existing: Option<String> = tx
                .query_row(
                    "SELECT lines_json FROM terminal_state WHERE panel_id = ?1",
                    params![delta.panel_id],
                    |row| row.get(0),
                )
                .optional()?;
            let mut lines: Vec<String> = match existing {
                Some(json) => serde_json::from_str(&json)?,
                None => Vec::new(),
            };
            apply_terminal_delta(&mut lines, delta);
            let json = serde_json::to_string(&lines)?;
            let rev_i64 = i64::try_from(delta.rev).unwrap_or(i64::MAX);
            tx.execute(
                "INSERT INTO terminal_state (panel_id, rev, lines_json) VALUES (?1, ?2, ?3)
                 ON CONFLICT(panel_id) DO UPDATE SET rev = excluded.rev, lines_json = excluded.lines_json",
                params![delta.panel_id, rev_i64, json],
            )?;
            cap_panel_table_rows(tx, "terminal_state")?;
        }
        SyncEventPayload::BrowserFrame { frame } => {
            let rev_i64 = i64::try_from(frame.rev).unwrap_or(i64::MAX);
            tx.execute(
                "INSERT INTO browser_state (panel_id, rev, width, height, png_b64, url, title)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(panel_id) DO UPDATE SET
                   rev = excluded.rev,
                   width = excluded.width,
                   height = excluded.height,
                   png_b64 = excluded.png_b64,
                   url = excluded.url,
                   title = excluded.title",
                params![
                    frame.panel_id,
                    rev_i64,
                    frame.width,
                    frame.height,
                    frame.png_b64,
                    frame.url,
                    frame.title
                ],
            )?;
            cap_panel_table_rows(tx, "browser_state")?;
        }
        SyncEventPayload::PanelRemoved { panel_id } => {
            tx.execute("DELETE FROM terminal_state WHERE panel_id = ?1", params![panel_id])?;
            tx.execute("DELETE FROM browser_state WHERE panel_id = ?1", params![panel_id])?;
        }
    }
    Ok(())
}

fn prune_orphan_panels(tx: &rusqlite::Transaction<'_>, workspaces: &[SyncWorkspace]) -> Result<()> {
    let active: HashSet<&str> = workspaces
        .iter()
        .flat_map(|ws| ws.panels.iter().map(|p| p.id.as_str()))
        .collect();

    for table in ["terminal_state", "browser_state"] {
        let query = format!("SELECT panel_id FROM {table}");
        let mut stmt = tx.prepare(&query)?;
        let stored_ids: Vec<String> = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(stmt);

        let delete_sql = format!("DELETE FROM {table} WHERE panel_id = ?1");
        for stored in stored_ids {
            if !active.contains(stored.as_str()) {
                tx.execute(&delete_sql, params![stored])?;
            }
        }
    }
    Ok(())
}

fn cap_panel_table_rows(tx: &rusqlite::Transaction<'_>, table: &str) -> Result<()> {
    let max_rows = i64::try_from(MAX_SYNC_TOTAL_PANELS).unwrap_or(256);
    let count_sql = format!("SELECT COUNT(*) FROM {table}");
    let count: i64 = tx.query_row(&count_sql, [], |row| row.get(0))?;
    let excess = count.saturating_sub(max_rows);
    if excess > 0 {
        let prune_sql =
            format!("DELETE FROM {table} WHERE rowid IN (SELECT rowid FROM {table} ORDER BY rowid ASC LIMIT ?1)");
        tx.execute(&prune_sql, params![excess])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_sync_protocol::{SyncAttention, SyncPanelKind, SyncPanelSummary, compute_terminal_delta};

    #[test]
    fn store_persists_scrollback_prunes_orphans_and_resumes_from_seq() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut store = RelayStore::open(&dir.path().join("relay.sqlite")).expect("open store");

        let ws = SyncWorkspace {
            id: "ws-1".to_string(),
            name: "horizon".to_string(),
            color_idx: 0,
            position: [0.0, 0.0],
            layout: Some("Grid".to_string()),
            active: true,
            panels: vec![SyncPanelSummary {
                id: "p-1".to_string(),
                workspace_id: "ws-1".to_string(),
                name: "Claude".to_string(),
                title: "Claude Code".to_string(),
                kind: SyncPanelKind::Claude,
                attention: SyncAttention::NeedsYou,
                rev: 1,
                rows: 24,
                cols: 80,
                position: [20.0, 20.0],
                size: [680.0, 460.0],
                line_count: 2,
                browser_url: None,
                browser_loading: false,
                handoff_reason: None,
            }],
        };

        let initial_lines = vec!["line 1".to_string(), "Approve? [y/n]".to_string()];
        let ev1 = store
            .apply_updates(vec![
                SyncEventPayload::BoardUpdated {
                    workspaces: vec![ws.clone()],
                },
                SyncEventPayload::TerminalFull {
                    content: SyncTerminalContent {
                        panel_id: "p-1".to_string(),
                        rev: 1,
                        lines: initial_lines.clone(),
                    },
                },
                SyncEventPayload::TerminalFull {
                    content: SyncTerminalContent {
                        panel_id: "orphan-panel".to_string(),
                        rev: 1,
                        lines: vec!["stale".to_string()],
                    },
                },
            ])
            .expect("apply initial");
        assert_eq!(ev1.len(), 3);
        let seq_after_init = ev1[2].seq;

        let next_lines = vec![
            "line 1".to_string(),
            "Approve? [y/n] y".to_string(),
            "Done.".to_string(),
        ];
        let delta = compute_terminal_delta("p-1", &initial_lines, &next_lines, 2);
        store
            .apply_updates(vec![
                SyncEventPayload::BoardUpdated { workspaces: vec![ws] },
                SyncEventPayload::TerminalDelta { delta },
            ])
            .expect("apply delta");

        match store.catch_up(seq_after_init).expect("incremental catch up") {
            CatchUp::Events(events) => assert_eq!(events.len(), 2),
            CatchUp::Snapshot { .. } => panic!("expected incremental events"),
        }

        match store.catch_up(0).expect("snapshot catch up") {
            CatchUp::Snapshot { seq, terminals, .. } => {
                assert_eq!(seq, 5);
                assert_eq!(terminals.len(), 1);
                assert_eq!(terminals[0].panel_id, "p-1");
                assert_eq!(terminals[0].lines, next_lines);
            }
            CatchUp::Events(_) => panic!("expected snapshot"),
        }
    }

    #[test]
    fn catch_up_falls_back_to_snapshot_when_events_exceed_byte_or_count_budget() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut store = RelayStore::open(&dir.path().join("relay.sqlite")).expect("open store");
        let init = store
            .apply_updates(vec![SyncEventPayload::TerminalFull {
                content: SyncTerminalContent {
                    panel_id: "p-1".to_string(),
                    rev: 1,
                    lines: vec!["seed".to_string()],
                },
            }])
            .expect("seed");
        let since_seq = init[0].seq;

        let large_png = "B".repeat(300_000);
        let burst: Vec<SyncEventPayload> = (1..=20u64)
            .map(|rev| SyncEventPayload::BrowserFrame {
                frame: SyncBrowserFrame {
                    panel_id: "b-1".to_string(),
                    rev,
                    width: 640,
                    height: 480,
                    png_b64: large_png.clone(),
                    url: "https://example.com".to_string(),
                    title: "Example".to_string(),
                },
            })
            .collect();
        store.apply_updates(burst).expect("apply large burst");

        // 20 * 300 KiB > MAX_INCREMENTAL_CATCHUP_BYTES (4 MiB) -> deduplicated Snapshot with 1 browser frame.
        match store.catch_up(since_seq).expect("catch up after byte burst") {
            CatchUp::Snapshot {
                seq, browser_frames, ..
            } => {
                assert_eq!(seq, 21);
                assert_eq!(browser_frames.len(), 1);
                assert_eq!(browser_frames[0].rev, 20);
            }
            CatchUp::Events(_) => panic!("expected snapshot fallback on > 4 MiB catch-up"),
        }
    }
}
