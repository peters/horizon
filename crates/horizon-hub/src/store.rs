use std::collections::HashMap;
use std::path::Path;

use horizon_sync_protocol::{
    BoardSummary, MAX_AGENT_MODEL_CATALOGS, MAX_LABEL_CHARS, MAX_SYNC_MACHINES, MAX_SYNC_NODES,
    MAX_SYNC_SCROLLBACK_LINES, MAX_SYNC_TOTAL_PANELS, MAX_SYNC_WORKSPACES, NodePublish, NodeSummary, PanelSummary,
    PendingRestart, ProtocolValidationError, sanitize_label, sanitize_pending_restart,
};
use prost::Message;
use rusqlite::{Connection, OptionalExtension as _, Params, Row, Transaction, TransactionBehavior, params};
use uuid::Uuid;

use crate::{HubError, Result};

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS hub_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS devices (device_id TEXT PRIMARY KEY, display_name TEXT NOT NULL, role INTEGER NOT NULL, token_sha256 BLOB NOT NULL, node_id TEXT NOT NULL, created_at_ms INTEGER NOT NULL, revoked_at_ms INTEGER, last_seen_ms INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS recovery_pins (
    device_id TEXT PRIMARY KEY REFERENCES devices(device_id) ON DELETE CASCADE,
    handle TEXT UNIQUE NOT NULL, public_key BLOB NOT NULL
);
CREATE TRIGGER IF NOT EXISTS retire_recovery_pin AFTER UPDATE OF token_sha256, revoked_at_ms, node_id ON devices
WHEN NEW.token_sha256 != OLD.token_sha256 OR NEW.revoked_at_ms IS NOT NULL OR NEW.node_id != ''
BEGIN DELETE FROM recovery_pins WHERE device_id = OLD.device_id; END;
CREATE TABLE IF NOT EXISTS pairing_codes (code_id TEXT PRIMARY KEY, code_sha256 BLOB NOT NULL, role INTEGER NOT NULL, node_id TEXT NOT NULL, created_at_ms INTEGER NOT NULL, expires_at_ms INTEGER NOT NULL, redeemed_at_ms INTEGER, redeemed_device_id TEXT, failed_attempts INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS nodes (node_id TEXT PRIMARY KEY, owner_device_id TEXT NOT NULL, display_name TEXT NOT NULL, color_idx INTEGER NOT NULL, online INTEGER NOT NULL, last_seen_ms INTEGER NOT NULL, catalog_rev INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS workspaces (node_id TEXT NOT NULL, workspace_id TEXT NOT NULL, sort_order INTEGER NOT NULL DEFAULT 0, proto BLOB NOT NULL, PRIMARY KEY (node_id, workspace_id));
CREATE TABLE IF NOT EXISTS panels (node_id TEXT NOT NULL, panel_id TEXT NOT NULL, workspace_id TEXT NOT NULL, sort_order INTEGER NOT NULL DEFAULT 0, proto BLOB NOT NULL, PRIMARY KEY (node_id, panel_id));
CREATE TABLE IF NOT EXISTS machines (node_id TEXT NOT NULL, name TEXT NOT NULL, proto BLOB NOT NULL, PRIMARY KEY (node_id, name));
CREATE TABLE IF NOT EXISTS agent_models (node_id TEXT NOT NULL, kind INTEGER NOT NULL, proto BLOB NOT NULL, PRIMARY KEY (node_id, kind));
CREATE TABLE IF NOT EXISTS panel_screens (node_id TEXT NOT NULL, panel_id TEXT NOT NULL, epoch INTEGER NOT NULL, screen_rev INTEGER NOT NULL, proto BLOB NOT NULL, PRIMARY KEY (node_id, panel_id));
CREATE TABLE IF NOT EXISTS panel_logs (node_id TEXT NOT NULL, panel_id TEXT NOT NULL, epoch INTEGER NOT NULL, base_line_no INTEGER NOT NULL, tail_line_no INTEGER NOT NULL, total_bytes INTEGER NOT NULL, PRIMARY KEY (node_id, panel_id));
CREATE TABLE IF NOT EXISTS scrollback_lines (node_id TEXT NOT NULL, panel_id TEXT NOT NULL, epoch INTEGER NOT NULL, line_no INTEGER NOT NULL, text TEXT NOT NULL, byte_len INTEGER NOT NULL, PRIMARY KEY (node_id, panel_id, epoch, line_no));
CREATE TABLE IF NOT EXISTS input_queue (device_id TEXT NOT NULL, input_seq INTEGER NOT NULL, target_node_id TEXT NOT NULL, target_panel_id TEXT NOT NULL, created_at_ms INTEGER NOT NULL, expires_at_ms INTEGER NOT NULL, proto BLOB NOT NULL, outcome INTEGER NOT NULL, detail TEXT NOT NULL, status_delivered INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (device_id, input_seq));
CREATE INDEX IF NOT EXISTS idx_input_node_pending ON input_queue (target_node_id, outcome, expires_at_ms);
";
const SQL_UPSERT_NODE: &str = "INSERT INTO nodes (node_id, owner_device_id, display_name, color_idx, online, last_seen_ms, catalog_rev) VALUES (?1, ?2, ?3, ?4, 1, ?5, 0) ON CONFLICT(node_id) DO UPDATE SET display_name = excluded.display_name, color_idx = excluded.color_idx, online = 1, last_seen_ms = excluded.last_seen_ms, pending_restart = NULL";
const SQL_SUMMARY_PANELS: &str = "SELECT p.proto, COALESCE(l.epoch, 0), COALESCE(l.base_line_no, 0), COALESCE(l.tail_line_no, 0), COALESCE(s.epoch, 0), COALESCE(s.screen_rev, 0) FROM panels p LEFT JOIN panel_logs l ON l.node_id = p.node_id AND l.panel_id = p.panel_id LEFT JOIN panel_screens s ON s.node_id = p.node_id AND s.panel_id = p.panel_id ORDER BY p.node_id ASC, p.workspace_id ASC, p.sort_order ASC, p.panel_id ASC";
const SQL_PANEL_HEADS: &str = "SELECT p.node_id, p.panel_id, COALESCE(l.epoch, 0), COALESCE(l.tail_line_no, 0), COALESCE(s.epoch, 0), COALESCE(s.screen_rev, 0) FROM panels p LEFT JOIN panel_logs l ON l.node_id = p.node_id AND l.panel_id = p.panel_id LEFT JOIN panel_screens s ON s.node_id = p.node_id AND s.panel_id = p.panel_id";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PanelHead {
    pub(crate) log_epoch: u64,
    pub(crate) tail_line_no: u64,
    pub(crate) screen_epoch: u64,
    pub(crate) screen_rev: u64,
}

pub(crate) const fn verr(err: ProtocolValidationError) -> HubError {
    HubError::Validation(err)
}

pub struct HubStore {
    pub(crate) conn: Connection,
    store_id: String,
}

impl HubStore {
    /// # Errors
    /// Returns [`HubError`] if path permissions/symlinks are unsafe or SQLite initialization fails.
    pub fn open(path: &Path) -> Result<Self> {
        prepare_private_db_file(path)?;
        let mut conn = Connection::open(path)?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;")?;
        conn.execute_batch(SCHEMA_SQL)?;
        ensure_schema_columns(&conn)?;
        // Older hubs marked results on enqueue. Protect retained results from pruning until a peer confirms them.
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.execute(
            "INSERT OR IGNORE INTO hub_meta VALUES ('input_status_receipts', '1')",
            [],
        )? != 0
        {
            tx.execute(
                "UPDATE input_queue SET status_delivered = 0 WHERE status_delivered != 0",
                [],
            )?;
        }
        tx.commit()?;
        let fresh = format!("store-{}", Uuid::new_v4().simple());
        conn.execute(
            "INSERT OR IGNORE INTO hub_meta (key, value) VALUES ('store_id', ?1)",
            params![fresh],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO hub_meta (key, value) VALUES ('board_rev', '1')",
            [],
        )?;
        let store_id = conn.query_row("SELECT value FROM hub_meta WHERE key = 'store_id'", [], |r| r.get(0))?;
        Ok(Self { conn, store_id })
    }

    pub(crate) fn reset_presence(&mut self) -> Result {
        self.conn.execute("UPDATE nodes SET online = 0", [])?;
        Ok(())
    }

    pub(crate) fn load_panel_heads(&self) -> Result<HashMap<(String, String), PanelHead>> {
        let rows = query_vec(&self.conn, SQL_PANEL_HEADS, [], |r| {
            let key = (r.get::<_, String>(0)?, r.get::<_, String>(1)?);
            let head = PanelHead {
                log_epoch: from_i64(r.get(2)?),
                tail_line_no: from_i64(r.get(3)?),
                screen_epoch: from_i64(r.get(4)?),
                screen_rev: from_i64(r.get(5)?),
            };
            Ok((key, head))
        })?;
        Ok(rows.into_iter().collect())
    }

    #[must_use]
    pub fn store_id(&self) -> &str {
        &self.store_id
    }

    pub(crate) fn primary_online_node(&self) -> Result<Option<(String, String)>> {
        self.conn
            .query_row(
                "SELECT node_id, display_name FROM nodes WHERE online != 0 ORDER BY node_id ASC LIMIT 1",
                [],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(Into::into)
    }

    pub(crate) fn imm_tx(&mut self) -> Result<Transaction<'_>> {
        self.conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(Into::into)
    }

    /// # Errors
    /// Returns [`HubError`] on SQLite failure.
    pub fn revoke_device(&mut self, id: &str, now_ms: u64) -> Result<bool> {
        let now_i = sql_i64(now_ms)?;
        let tx = self.imm_tx()?;
        let n = tx.execute(
            "UPDATE devices SET revoked_at_ms = ?1 WHERE device_id = ?2 AND revoked_at_ms IS NULL",
            params![now_i, id],
        )?;
        if n > 0 {
            tx.execute(
                "UPDATE nodes SET online = 0, last_seen_ms = ?1 WHERE owner_device_id = ?2",
                params![now_i, id],
            )?;
            bump_board_rev(&tx)?;
        }
        tx.commit()?;
        Ok(n > 0)
    }

    pub(crate) fn register_node_online(
        &mut self,
        node_id: &str,
        dev_id: &str,
        name: &str,
        color: u32,
        now_ms: u64,
    ) -> Result {
        let now_i = sql_i64(now_ms)?;
        let tx = self.imm_tx()?;
        let owner: Option<String> = tx
            .query_row(
                "SELECT owner_device_id FROM nodes WHERE node_id = ?1",
                params![node_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(existing) = owner {
            if existing != dev_id {
                return Err(verr(ProtocolValidationError::IdentityConflict("node.owner_device_id")));
            }
        } else {
            let cnt = count_rows(&tx, "SELECT COUNT(*) FROM nodes")?;
            if cnt >= MAX_SYNC_NODES {
                return Err(verr(ProtocolValidationError::CountExceeded(
                    "nodes",
                    cnt.saturating_add(1),
                    MAX_SYNC_NODES,
                )));
            }
        }
        tx.execute(
            SQL_UPSERT_NODE,
            params![
                node_id,
                dev_id,
                clean_or_default(name, node_id),
                i64::from(color),
                now_i
            ],
        )?;
        bump_board_rev(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn set_node_offline(&mut self, node_id: &str, now_ms: u64) -> Result {
        let now_i = sql_i64(now_ms)?;
        let tx = self.imm_tx()?;
        tx.execute(
            "UPDATE nodes SET online = 0, last_seen_ms = ?1 WHERE node_id = ?2",
            params![now_i, node_id],
        )?;
        bump_board_rev(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn touch_node_seen(&self, node_id: &str, now_ms: u64) -> Result {
        self.conn.execute(
            "UPDATE nodes SET last_seen_ms = ?1 WHERE node_id = ?2",
            params![sql_i64(now_ms)?, node_id],
        )?;
        Ok(())
    }

    pub(crate) fn touch_device_seen(&self, device_id: &str, now_ms: u64) -> Result {
        self.conn.execute(
            "UPDATE devices SET last_seen_ms = MAX(last_seen_ms, ?1) WHERE device_id = ?2",
            params![sql_i64(now_ms)?, device_id],
        )?;
        Ok(())
    }

    pub(crate) fn apply_node_publish(&mut self, m: &NodePublish, now_ms: u64) -> Result<bool> {
        let (rev_i, now_i) = (sql_i64(m.catalog_rev)?, sql_i64(now_ms)?);
        if m.workspaces.iter().any(|w| w.node_id != m.node_id)
            || m.panels.iter().any(|p| p.node_id != m.node_id)
            || m.machines.iter().any(|mc| mc.node_id != m.node_id)
            || m.agent_models.iter().any(|c| c.node_id != m.node_id)
        {
            return Err(verr(ProtocolValidationError::IdentityConflict("node_publish.node_id")));
        }
        let tx = self.imm_tx()?;
        let cur_rev: i64 = tx
            .query_row(
                "SELECT catalog_rev FROM nodes WHERE node_id = ?1",
                params![m.node_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(HubError::Auth("unregistered node"))?;
        if m.catalog_rev > 0 && m.catalog_rev < from_i64(cur_rev) {
            return Ok(false);
        }
        let tot_ws = count_other_node(&tx, "workspaces", &m.node_id)?.saturating_add(m.workspaces.len());
        let tot_pn = count_other_node(&tx, "panels", &m.node_id)?.saturating_add(m.panels.len());
        let tot_mc = count_other_node(&tx, "machines", &m.node_id)?.saturating_add(m.machines.len());
        let tot_am = count_other_node(&tx, "agent_models", &m.node_id)?.saturating_add(m.agent_models.len());
        if tot_am > MAX_AGENT_MODEL_CATALOGS {
            return Err(verr(ProtocolValidationError::CountExceeded(
                "agent_models",
                tot_am,
                MAX_AGENT_MODEL_CATALOGS,
            )));
        }
        if tot_ws > MAX_SYNC_WORKSPACES {
            return Err(verr(ProtocolValidationError::CountExceeded(
                "workspaces",
                tot_ws,
                MAX_SYNC_WORKSPACES,
            )));
        }
        if tot_pn > MAX_SYNC_TOTAL_PANELS {
            return Err(verr(ProtocolValidationError::CountExceeded(
                "panels",
                tot_pn,
                MAX_SYNC_TOTAL_PANELS,
            )));
        }
        if tot_mc > MAX_SYNC_MACHINES {
            return Err(verr(ProtocolValidationError::CountExceeded(
                "machines",
                tot_mc,
                MAX_SYNC_MACHINES,
            )));
        }
        tx.execute("DELETE FROM workspaces WHERE node_id = ?1", params![m.node_id])?;
        for ws in &m.workspaces {
            tx.execute(
                "INSERT INTO workspaces (node_id, workspace_id, sort_order, proto) VALUES (?1, ?2, ?3, ?4)",
                params![m.node_id, ws.workspace_id, i64::from(ws.sort_order), ws.encode_to_vec()],
            )?;
        }
        tx.execute("DELETE FROM panels WHERE node_id = ?1", params![m.node_id])?;
        for p in &m.panels {
            tx.execute(
                "INSERT INTO panels (node_id, panel_id, workspace_id, sort_order, proto) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    m.node_id,
                    p.panel_id,
                    p.workspace_id,
                    i64::from(p.sort_order),
                    p.encode_to_vec()
                ],
            )?;
        }
        tx.execute("DELETE FROM machines WHERE node_id = ?1", params![m.node_id])?;
        for mc in &m.machines {
            tx.execute(
                "INSERT INTO machines (node_id, name, proto) VALUES (?1, ?2, ?3)",
                params![m.node_id, mc.name, mc.encode_to_vec()],
            )?;
        }
        tx.execute("DELETE FROM agent_models WHERE node_id = ?1", params![m.node_id])?;
        for catalog in &m.agent_models {
            tx.execute(
                "INSERT INTO agent_models (node_id, kind, proto) VALUES (?1, ?2, ?3)",
                params![m.node_id, i64::from(catalog.kind), catalog.encode_to_vec()],
            )?;
        }
        for tbl in ["panel_screens", "panel_logs", "scrollback_lines"] {
            let prune = format!(
                "DELETE FROM {tbl} WHERE node_id = ?1 AND panel_id NOT IN (SELECT panel_id FROM panels WHERE node_id = ?1)"
            );
            tx.execute(&prune, params![m.node_id])?;
        }
        tx.execute(
            "UPDATE nodes SET catalog_rev = ?1, last_seen_ms = ?2, pending_restart = ?3 WHERE node_id = ?4",
            params![rev_i, now_i, pending_restart_blob(m), m.node_id],
        )?;
        bump_board_rev(&tx)?;
        tx.commit()?;
        Ok(true)
    }

    /// # Errors
    /// Returns [`HubError`] on SQLite failure.
    pub fn board_summary(&self) -> Result<BoardSummary> {
        let rev_s: String = self
            .conn
            .query_row("SELECT value FROM hub_meta WHERE key = 'board_rev'", [], |r| r.get(0))?;
        let nodes = query_vec(
            &self.conn,
            "SELECT node_id, display_name, color_idx, online, last_seen_ms, pending_restart FROM nodes ORDER BY node_id ASC",
            [],
            |r| {
                let col = u32::try_from(r.get::<_, i64>(2)?).unwrap_or(0);
                let pending_restart = r
                    .get::<_, Option<Vec<u8>>>(5)?
                    .and_then(|blob| PendingRestart::decode(blob.as_slice()).ok());
                Ok(NodeSummary {
                    node_id: r.get(0)?,
                    display_name: r.get(1)?,
                    color_idx: col,
                    online: r.get::<_, i64>(3)? != 0,
                    last_seen_ms: from_i64(r.get(4)?),
                    pending_restart,
                    health: None,
                    desktops: Vec::new(),
                    run_id: 0,
                })
            },
        )?;
        let workspaces = decode_blobs(
            &self.conn,
            "SELECT proto FROM workspaces ORDER BY node_id ASC, sort_order ASC, workspace_id ASC",
            [],
        )?;
        let rows = query_vec(&self.conn, SQL_SUMMARY_PANELS, [], |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                from_i64(r.get(1)?),
                from_i64(r.get(2)?),
                from_i64(r.get(3)?),
                from_i64(r.get(4)?),
                from_i64(r.get(5)?),
            ))
        })?;
        let mut panels = Vec::with_capacity(rows.len());
        for (blob, log_ep, log_base, tail, scr_ep, scr_rev) in rows {
            if let Ok(mut p) = PanelSummary::decode(blob.as_slice()) {
                if log_ep > 0 && (log_ep, tail) >= (p.epoch, p.tail_line_no) {
                    let cap = if p.scrollback_limit > 0 {
                        u64::from(p.scrollback_limit)
                    } else {
                        MAX_SYNC_SCROLLBACK_LINES as u64
                    };
                    let log_hist = tail.saturating_sub(log_base).min(cap);
                    p.history_lines = if log_ep > p.epoch {
                        log_hist
                    } else {
                        p.history_lines.max(log_hist).min(cap)
                    };
                    (p.epoch, p.tail_line_no) = (log_ep, tail);
                }
                if scr_ep >= p.epoch {
                    (p.epoch, p.screen_rev) = (scr_ep, scr_rev.max(p.screen_rev));
                }
                panels.push(p);
            }
        }
        let machines = decode_blobs(
            &self.conn,
            "SELECT proto FROM machines ORDER BY node_id ASC, name ASC",
            [],
        )?;
        let agent_models = decode_blobs(
            &self.conn,
            "SELECT proto FROM agent_models ORDER BY node_id ASC, kind ASC",
            [],
        )?;
        Ok(BoardSummary {
            store_id: self.store_id.clone(),
            board_rev: rev_s.parse().unwrap_or(1),
            nodes,
            workspaces,
            panels,
            machines,
            agent_models,
        })
    }
}

/// The sanitized pending restart of a publish, as the blob of its node row.
fn pending_restart_blob(m: &NodePublish) -> Option<Vec<u8>> {
    let mut restart = m.pending_restart.clone();
    sanitize_pending_restart(&mut restart);
    restart.map(|pending| pending.encode_to_vec())
}

fn ensure_schema_columns(conn: &Connection) -> Result {
    for (table, column, alter_sql) in [
        (
            "workspaces",
            "sort_order",
            "ALTER TABLE workspaces ADD COLUMN sort_order INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "panels",
            "sort_order",
            "ALTER TABLE panels ADD COLUMN sort_order INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "pairing_codes",
            "failed_attempts",
            "ALTER TABLE pairing_codes ADD COLUMN failed_attempts INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "devices",
            "last_seen_ms",
            "ALTER TABLE devices ADD COLUMN last_seen_ms INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "nodes",
            "pending_restart",
            "ALTER TABLE nodes ADD COLUMN pending_restart BLOB",
        ),
    ] {
        let pragma = format!("PRAGMA table_info({table})");
        let cols = query_vec(conn, &pragma, [], |r| r.get::<_, String>(1))?;
        if !cols.iter().any(|name| name == column) {
            conn.execute(alter_sql, [])?;
        }
    }
    Ok(())
}

pub(crate) fn query_vec<T>(
    conn: &Connection,
    sql: &str,
    params: impl Params,
    f: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    let mut st = conn.prepare(sql)?;
    st.query_map(params, f)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

pub(crate) fn decode_blobs<M: Message + Default>(conn: &Connection, sql: &str, params: impl Params) -> Result<Vec<M>> {
    Ok(query_vec(conn, sql, params, |r| r.get::<_, Vec<u8>>(0))?
        .into_iter()
        .filter_map(|b| M::decode(b.as_slice()).ok())
        .collect())
}

pub(crate) fn bump_board_rev(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE hub_meta SET value = CAST(CAST(value AS INTEGER) + 1 AS TEXT) WHERE key = 'board_rev'",
        [],
    )
    .map(|_| ())
}

pub(crate) fn sql_i64(val: u64) -> Result<i64> {
    i64::try_from(val).map_err(|_| verr(ProtocolValidationError::InvalidPayload("u64_exceeds_sqlite_i64")))
}

pub(crate) fn from_i64(val: i64) -> u64 {
    u64::try_from(val).unwrap_or(0)
}

pub(crate) fn count_rows(conn: &Connection, sql: &str) -> Result<usize> {
    Ok(usize::try_from(conn.query_row(sql, [], |r| r.get::<_, i64>(0))?).unwrap_or(0))
}

fn count_other_node(conn: &Connection, tbl: &str, node_id: &str) -> Result<usize> {
    let n: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM {tbl} WHERE node_id != ?1"),
        params![node_id],
        |r| r.get(0),
    )?;
    Ok(usize::try_from(n).unwrap_or(0))
}

pub(crate) fn clean_or_default(raw: &str, fallback: &str) -> String {
    let clean = sanitize_label(raw, MAX_LABEL_CHARS);
    if clean.is_empty() { fallback.to_string() } else { clean }
}

fn prepare_private_db_file(path: &Path) -> Result {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        if std::fs::symlink_metadata(parent).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(HubError::Config(format!(
                "refusing symlinked parent directory '{}'",
                parent.display()
            )));
        }
        if !parent.exists() {
            std::fs::create_dir_all(parent)?;
            set_unix_mode(parent, 0o700)?;
        }
    }
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err(HubError::Config(format!(
                "database '{}' must be a regular file",
                path.display()
            )));
        }
        #[cfg(unix)]
        if (std::os::unix::fs::MetadataExt::mode(&meta) & 0o077) != 0 {
            return Err(HubError::Config(format!(
                "database '{}' must have 0600 permissions",
                path.display()
            )));
        }
        return Ok(());
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let _ = opts.open(path)?;
    set_unix_mode(path, 0o600)
}

#[cfg(unix)]
fn set_unix_mode(path: &Path, mode: u32) -> Result {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).map_err(Into::into)
}

#[cfg(not(unix))]
fn set_unix_mode(_path: &Path, _mode: u32) -> Result {
    Ok(())
}
