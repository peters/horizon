use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::time::Duration;

use horizon_sync_protocol::{
    BoardSummary, ClientInput, ClientInputPayload, DeviceRole, EnvelopePayload, InputAck, InputOutcome, InputStatus,
    LineLogBatch, PRUNED_INPUT_STATUS_DETAIL, PanelMirrorState, ProtocolValidationError, RetentionPolicy, SyncEnvelope,
    Welcome, authorize_input_for_role, decode_and_sanitize_envelope, effective_input_ttl_ms, encode_envelope,
    is_input_expired, validate_sync_id,
};
use rusqlite::{Connection, OptionalExtension as _, Transaction, TransactionBehavior, params};

use super::{PubResult, SyncError};

pub(super) const MAX_DISMISSED_PANELS: usize = 1_024;
// This local history entry is distinct from NULL (pending) and from every wire outcome.
const PRUNED_INPUT_OUTCOME: i32 = -1;

const SCHEMA_SQL: &str = "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA temp_store=MEMORY; CREATE TABLE IF NOT EXISTS sub_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID; CREATE TABLE IF NOT EXISTS cached_board (singleton INTEGER PRIMARY KEY CHECK (singleton=1), store_id TEXT NOT NULL, proto BLOB NOT NULL); CREATE TABLE IF NOT EXISTS cached_panels (node_id TEXT NOT NULL, panel_id TEXT NOT NULL, epoch INTEGER NOT NULL, base_line_no INTEGER NOT NULL, tail_line_no INTEGER NOT NULL, screen_rev INTEGER NOT NULL, screen_proto BLOB, PRIMARY KEY (node_id, panel_id)) WITHOUT ROWID; CREATE TABLE IF NOT EXISTS cached_scrollback (node_id TEXT NOT NULL, panel_id TEXT NOT NULL, line_no INTEGER NOT NULL, ansi TEXT NOT NULL, PRIMARY KEY (node_id, panel_id, line_no)) WITHOUT ROWID; CREATE TABLE IF NOT EXISTS input_outbox (input_seq INTEGER PRIMARY KEY, device_id TEXT NOT NULL, target_node_id TEXT NOT NULL, target_panel_id TEXT NOT NULL, created_at_ms INTEGER NOT NULL, ttl_ms INTEGER NOT NULL, acked INTEGER NOT NULL DEFAULT 0, outcome INTEGER, detail TEXT NOT NULL DEFAULT '', input_proto BLOB); CREATE TABLE IF NOT EXISTS dismissed_panels (node_id TEXT NOT NULL, panel_id TEXT NOT NULL, PRIMARY KEY (node_id, panel_id)) WITHOUT ROWID;";
const SQL_RECORDS: &str = "SELECT input_seq, device_id, target_node_id, target_panel_id, created_at_ms, ttl_ms, acked, outcome, detail FROM input_outbox ORDER BY input_seq ASC";
const SQL_PANELS: &str = "SELECT node_id, panel_id, epoch, base_line_no, tail_line_no, screen_proto FROM cached_panels";
const SQL_DISMISSED: &str = "SELECT node_id, panel_id FROM dismissed_panels";
const SQL_INS_DISMISSED: &str = "INSERT OR IGNORE INTO dismissed_panels VALUES (?1, ?2)";
const SQL_DEL_DISMISSED: &str = "DELETE FROM dismissed_panels WHERE node_id=?1 AND panel_id=?2";
const SQL_LINES: &str = "SELECT ansi FROM cached_scrollback WHERE node_id=?1 AND panel_id=?2 AND line_no>=?3 AND line_no<?4 ORDER BY line_no ASC";
const SQL_INS_PANEL: &str = "INSERT OR REPLACE INTO cached_panels VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)";
const SQL_INS_OUTBOX: &str = "INSERT OR IGNORE INTO input_outbox VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, NULL, '', ?7)";
const SQL_INS_BOARD: &str = "INSERT OR REPLACE INTO cached_board VALUES (1, ?1, ?2)";
const SQL_DEL_SB: &str = "DELETE FROM cached_scrollback WHERE node_id=?1 AND panel_id=?2";
const SQL_TRIM: &str = "DELETE FROM cached_scrollback WHERE node_id=?1 AND panel_id=?2 AND (line_no<?3 OR line_no>=?4)";
const SQL_UNACKED: &str = "SELECT input_proto FROM input_outbox WHERE outcome IS NULL AND acked=0 ORDER BY input_seq";
const SQL_EXP: &str = "UPDATE input_outbox SET outcome=?1, detail='expired before delivery', input_proto=NULL WHERE outcome IS NULL AND acked=0 AND created_at_ms+ttl_ms<?2";
const SQL_PRUNE: &str = "DELETE FROM input_outbox WHERE outcome IS NOT NULL AND input_seq NOT IN (SELECT input_seq FROM input_outbox WHERE outcome IS NOT NULL ORDER BY input_seq DESC LIMIT 256)";
const SQL_ACK: &str = "UPDATE input_outbox SET acked=1 WHERE outcome IS NULL AND input_seq<=?1";
const SQL_STATUS: &str = "UPDATE input_outbox SET acked=1, outcome=?1, detail=?2, input_proto=NULL WHERE input_seq=?3";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DismissedOp {
    Dismiss(String, String),
    Reopen(String, String),
    ReopenAll,
}

type PanelMap = HashMap<(String, String), PanelMirrorState>;
pub(super) type PrepCtx<'a> = (&'a str, DeviceRole, u64, u32, u64);
pub(super) type OutboxSnap = (u64, Vec<SyncInputRecord>);
pub(super) type HydratedCache = (Option<String>, Option<BoardSummary>, PanelMap, OutboxSnap);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncInputRecord {
    pub device_id: String,
    pub input_seq: u64,
    pub target_node_id: String,
    pub target_panel_id: String,
    pub created_at_ms: u64,
    pub ttl_ms: u32,
    pub acked: bool,
    pub outcome: Option<InputOutcome>,
    pub detail: String,
}

pub(super) fn prepare_input(c: PrepCtx<'_>, dst: (&str, &str), p: ClientInputPayload) -> PubResult<ClientInput> {
    let _ = c.2.checked_add(1).ok_or(SyncError::OutboxFull)?;
    let mut raw = ClientInput::default();
    (raw.device_id, raw.input_seq, raw.created_at_ms) = (c.0.into(), c.2, c.4);
    (raw.target_node_id, raw.target_panel_id) = (dst.0.into(), dst.1.into());
    (raw.ttl_ms, raw.payload) = (effective_input_ttl_ms(c.3), Some(p));
    let raw_bytes = encode_env(EnvelopePayload::ClientInput(raw))?;
    let bad = ProtocolValidationError::InvalidPayload("client_input");
    let Some(EnvelopePayload::ClientInput(clean)) = decode_and_sanitize_envelope(&raw_bytes)?.payload else {
        return Err(SyncError::Validation(bad));
    };
    if c.1 != DeviceRole::Unspecified {
        authorize_input_for_role(c.1, &clean)?;
    }
    let _ = sql_i64(clean.created_at_ms.saturating_add(u64::from(clean.ttl_ms)))?;
    Ok(clean)
}

/// Per-row SQLite subscriber cache and durable `InputOutbox` keyed by `store_id` and `(node_id, panel_id)`.
pub struct SyncSubscriberCache(Connection, String, RetentionPolicy);

impl SyncSubscriberCache {
    /// # Errors
    /// Returns [`SyncError`] when `device_id` is invalid, file permissions are unsafe, or SQLite fails.
    pub fn open(path: &Path, device_id: &str, retention: RetentionPolicy) -> PubResult<Self> {
        validate_sync_id(device_id, "device_id")?;
        prepare_private_cache_file(path)?;
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_millis(5_000))?;
        conn.execute_batch(SCHEMA_SQL)?;
        let tx = imm_tx(&mut conn)?;
        match meta_str(&tx, "device_id")? {
            Some(prev) if prev != device_id => return Err(SyncError::InvalidCache("cache device_id mismatch".into())),
            Some(_) => {}
            None => {
                tx.execute_batch("INSERT INTO sub_meta VALUES ('acked_input_seq','0'),('next_input_seq','1')")?;
                set_meta(&tx, "device_id", device_id)?;
            }
        }
        tx.commit()?;
        Ok(Self(conn, device_id.into(), retention))
    }

    pub(super) fn outbox_view(&self) -> PubResult<OutboxSnap> {
        let mut st = self.0.prepare(SQL_RECORDS)?;
        let rows = st.query_map([], |r| {
            let mut rec = SyncInputRecord::default();
            (rec.input_seq, rec.device_id) = (from_i64(r.get(0)?), r.get(1)?);
            (rec.target_node_id, rec.target_panel_id) = (r.get(2)?, r.get(3)?);
            (rec.created_at_ms, rec.acked, rec.detail) = (from_i64(r.get(4)?), r.get::<_, i64>(6)? != 0, r.get(8)?);
            rec.ttl_ms = u32::try_from(r.get::<_, i64>(5)?.max(0)).unwrap_or(0);
            rec.outcome = match r.get::<_, Option<i32>>(7)? {
                Some(PRUNED_INPUT_OUTCOME) => Some(InputOutcome::Unspecified),
                value => value
                    .and_then(|v| InputOutcome::try_from(v).ok())
                    .filter(|&v| v != InputOutcome::Unspecified),
            };
            Ok(rec)
        })?;
        let recs = rows.collect::<Result<_, _>>()?;
        Ok((meta_u64(&self.0, "next_input_seq")?.max(1), recs))
    }

    pub(super) fn load_snapshot(&self) -> PubResult<HydratedCache> {
        let store_id = meta_str(&self.0, "store_id")?;
        let b_sql = "SELECT proto FROM cached_board WHERE singleton=1";
        let raw: Option<Vec<u8>> = self.0.query_row(b_sql, [], |r| r.get(0)).optional()?;
        let mut board = None;
        if let Some(b) = raw
            && let Some(EnvelopePayload::BoardSummary(mut s)) = decode_and_sanitize_envelope(&b)?.payload
        {
            s.nodes.iter_mut().for_each(|n| n.online = false);
            board = Some(s);
        }
        let mut p_st = self.0.prepare(SQL_PANELS)?;
        let q_p = p_st.query_map([], |r| {
            let k = (r.get::<_, String>(0)?, r.get::<_, String>(1)?);
            let p = (from_i64(r.get(2)?), from_i64(r.get(3)?), from_i64(r.get(4)?));
            Ok((k, p, r.get::<_, Option<Vec<u8>>>(5)?))
        })?;
        let rows: Vec<_> = q_p.collect::<Result<_, _>>()?;
        let mut mirrors = HashMap::with_capacity(rows.len());
        let mut l_st = self.0.prepare(SQL_LINES)?;
        for ((nid, pid), (ep, base, tail), scr_blob) in rows {
            let mut m = PanelMirrorState::with_retention(&nid, &pid, self.2);
            let q = l_st.query_map(params![nid, pid, sql_i64(base)?, sql_i64(tail)?], |r| r.get(0))?;
            let lines: Vec<String> = q.collect::<Result<_, _>>()?;
            if ep > 0 {
                let mut b = LineLogBatch::default();
                (b.node_id, b.panel_id, b.epoch) = (nid.clone(), pid.clone(), ep);
                (b.base_line_no, b.start_line_no, b.lines) = (base, base, lines);
                let _ = m.apply_line_log_batch(&b);
            }
            if let Some(bytes) = scr_blob
                && let Some(EnvelopePayload::ScreenSnapshot(mut s)) = decode_and_sanitize_envelope(&bytes)?.payload
            {
                (s.base_line_no, s.tail_line_no) = (m.base_line_no(), m.tail_line_no());
                let _ = m.apply_screen_snapshot(&s);
            }
            mirrors.insert((nid, pid), m);
        }
        Ok((store_id, board, mirrors, self.outbox_view()?))
    }

    pub(super) fn apply_welcome(&mut self, welcome: &Welcome) -> PubResult<bool> {
        validate_sync_id(&welcome.store_id, "store_id")?;
        let tx = imm_tx(&mut self.0)?;
        let prev_s = meta_str(&tx, "store_id")?;
        let changed = prev_s.as_deref().is_some_and(|s| s != welcome.store_id);
        if changed {
            tx.execute_batch("DELETE FROM cached_board; DELETE FROM cached_panels; DELETE FROM cached_scrollback; DELETE FROM input_outbox; DELETE FROM dismissed_panels; INSERT OR REPLACE INTO sub_meta VALUES ('acked_input_seq','0'),('next_input_seq','1');")?;
        }
        set_meta(&tx, "store_id", &welcome.store_id)?;
        let cur_acked = record_hub_ack(&tx, welcome.acked_input_seq)?;
        let cur_next = meta_u64(&tx, "next_input_seq")?.max(cur_acked.saturating_add(1));
        set_meta(&tx, "next_input_seq", &cur_next.to_string())?;
        tx.commit()?;
        Ok(changed)
    }

    pub(super) fn save_board_summary(&mut self, summary: &BoardSummary, gone: &[(String, String)]) -> PubResult<()> {
        let proto = encode_env(EnvelopePayload::BoardSummary(summary.clone()))?;
        let tx = imm_tx(&mut self.0)?;
        let sid = &summary.store_id;
        let _ = (!sid.is_empty()).then(|| set_meta(&tx, "store_id", sid)).transpose()?;
        tx.execute(SQL_INS_BOARD, params![summary.store_id, proto])?;
        for (nid, pid) in gone {
            tx.execute("DELETE FROM cached_panels WHERE node_id=?1 AND panel_id=?2", [nid, pid])?;
            tx.execute(SQL_DEL_SB, [nid, pid])?;
        }
        prune_stale_dismissed_rows(&tx, summary)?;
        tx.commit().map_err(Into::into)
    }

    pub(super) fn persist_panel_delta(&mut self, (nid, pid): (&str, &str), st: &PanelMirrorState) -> PubResult<()> {
        let (ep, base, tail, srev) = (st.epoch(), st.base_line_no(), st.tail_line_no(), st.known_screen_rev());
        let (ep_i, base_i, tail_i, srev_i) = (sql_i64(ep)?, sql_i64(base)?, sql_i64(tail)?, sql_i64(srev)?);
        let mut scr_blob = None;
        if let Some(mut s) = st.screen().cloned() {
            (s.base_line_no, s.tail_line_no) = (base, tail);
            scr_blob = Some(encode_env(EnvelopePayload::ScreenSnapshot(s))?);
        }
        let sb = st.scrollback();
        let tx = imm_tx(&mut self.0)?;
        let p_sql = "SELECT epoch, base_line_no, tail_line_no FROM cached_panels WHERE node_id=?1 AND panel_id=?2";
        let row_w = |r: &rusqlite::Row<'_>| Ok((from_i64(r.get(0)?), from_i64(r.get(1)?), from_i64(r.get(2)?)));
        let prev = tx.query_row(p_sql, params![nid, pid], row_w).optional()?;
        if prev != Some((ep, base, tail)) {
            if let Some((p_ep, pb, pt)) = prev
                && ep == p_ep
            {
                tx.execute(SQL_TRIM, params![nid, pid, base_i, tail_i])?;
                let pre = usize::try_from(pb.min(tail).saturating_sub(base)).unwrap_or(0);
                let app = usize::try_from(pt.max(base).saturating_sub(base)).unwrap_or(sb.len());
                insert_sb(&tx, (nid, pid, base), (0, pre), sb)?;
                insert_sb(&tx, (nid, pid, base), (app, sb.len()), sb)?;
            } else {
                tx.execute(SQL_DEL_SB, params![nid, pid])?;
                insert_sb(&tx, (nid, pid, base), (0, sb.len()), sb)?;
            }
        }
        tx.execute(SQL_INS_PANEL, params![nid, pid, ep_i, base_i, tail_i, srev_i, scr_blob])?;
        tx.commit().map_err(Into::into)
    }

    pub(super) fn persist_inputs(&mut self, inputs: &[ClientInput], now_ms: u64) -> PubResult<()> {
        let tx = imm_tx(&mut self.0)?;
        tx.execute(SQL_EXP, params![InputOutcome::Expired as i32, sql_i64(now_ms)?])?;
        for clean in inputs {
            let blob = encode_env(EnvelopePayload::ClientInput(clean.clone()))?;
            let (seq_i, ts_i) = (sql_i64(clean.input_seq)?, sql_i64(clean.created_at_ms)?);
            let (d, tn, tp) = (&clean.device_id, &clean.target_node_id, &clean.target_panel_id);
            let ttl_i = i64::from(clean.ttl_ms);
            tx.execute(SQL_INS_OUTBOX, params![seq_i, d, tn, tp, ts_i, ttl_i, blob])?;
        }
        if let Some(last) = inputs.last() {
            let next_seq = meta_u64(&tx, "next_input_seq")?.max(last.input_seq.saturating_add(1));
            set_meta(&tx, "next_input_seq", &next_seq.to_string())?;
        }
        tx.execute(SQL_PRUNE, [])?;
        tx.commit().map_err(Into::into)
    }

    pub(super) fn collect_unacked_replay(&mut self, now_ms: u64) -> PubResult<Vec<ClientInput>> {
        self.persist_inputs(&[], now_ms)?;
        let mut st = self.0.prepare(SQL_UNACKED)?;
        let blobs: Vec<Option<Vec<u8>>> = st.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
        let mut out = Vec::new();
        for bytes in blobs.into_iter().flatten() {
            if let Some(EnvelopePayload::ClientInput(i)) = decode_and_sanitize_envelope(&bytes)?.payload {
                let _ = (!is_input_expired(i.created_at_ms, i.ttl_ms, now_ms)).then(|| out.push(i));
            }
        }
        Ok(out)
    }

    pub(super) fn apply_input_ack(&mut self, ack: &InputAck) -> PubResult<()> {
        if ack.device_id == self.1 {
            let tx = imm_tx(&mut self.0)?;
            let _ = record_hub_ack(&tx, ack.acked_input_seq)?;
            tx.commit()?;
        }
        Ok(())
    }

    pub(super) fn archive_pruned_input(&self, seq: u64) -> PubResult<()> {
        self.0.execute(
            "UPDATE input_outbox SET outcome=?1, detail=?2, input_proto=NULL WHERE input_seq=?3 AND acked=1 AND (outcome IS NULL OR outcome=0)",
            params![PRUNED_INPUT_OUTCOME, PRUNED_INPUT_STATUS_DETAIL, sql_i64(seq)?],
        )?;
        Ok(())
    }

    pub(super) fn apply_status(&mut self, status: &InputStatus) -> PubResult<()> {
        if status.device_id == self.1 {
            let outcome = InputOutcome::try_from(status.outcome).unwrap_or(InputOutcome::Unspecified) as i32;
            let tx = imm_tx(&mut self.0)?;
            let next_seq = meta_u64(&tx, "next_input_seq")?.max(status.input_seq.saturating_add(1));
            set_meta(&tx, "next_input_seq", &next_seq.to_string())?;
            tx.execute(SQL_STATUS, params![outcome, status.detail, sql_i64(status.input_seq)?])?;
            tx.commit()?;
        }
        Ok(())
    }

    pub(super) fn load_dismissed_panels(&self) -> PubResult<HashSet<(String, String)>> {
        let mut st = self.0.prepare(SQL_DISMISSED)?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = HashSet::new();
        for row in rows {
            let (nid, pid) = row?;
            if validate_sync_id(&nid, "node_id").is_ok()
                && validate_sync_id(&pid, "panel_id").is_ok()
                && out.len() < MAX_DISMISSED_PANELS
            {
                out.insert((nid, pid));
            }
        }
        Ok(out)
    }

    pub(super) fn apply_dismissed_ops(&mut self, ops: &[DismissedOp]) -> PubResult<()> {
        if ops.is_empty() {
            return Ok(());
        }
        let tx = imm_tx(&mut self.0)?;
        for op in ops {
            match op {
                DismissedOp::Dismiss(nid, pid) => {
                    if validate_sync_id(nid, "node_id").is_ok() && validate_sync_id(pid, "panel_id").is_ok() {
                        let count: i64 = tx.query_row("SELECT COUNT(*) FROM dismissed_panels", [], |r| r.get(0))?;
                        if usize::try_from(count.max(0)).unwrap_or(MAX_DISMISSED_PANELS) < MAX_DISMISSED_PANELS {
                            tx.execute(SQL_INS_DISMISSED, params![nid, pid])?;
                        }
                    }
                }
                DismissedOp::Reopen(nid, pid) => {
                    tx.execute(SQL_DEL_DISMISSED, params![nid, pid])?;
                }
                DismissedOp::ReopenAll => {
                    tx.execute("DELETE FROM dismissed_panels", [])?;
                }
            }
        }
        tx.commit().map_err(Into::into)
    }
}

fn imm_tx(conn: &mut Connection) -> rusqlite::Result<Transaction<'_>> {
    conn.transaction_with_behavior(TransactionBehavior::Immediate)
}

fn prune_stale_dismissed_rows(tx: &Transaction<'_>, summary: &BoardSummary) -> rusqlite::Result<()> {
    let nodes_with_panels: HashSet<&str> = summary.panels.iter().map(|p| p.node_id.as_str()).collect();
    let prunable_nodes: HashSet<&str> = summary
        .nodes
        .iter()
        .filter(|n| n.online && nodes_with_panels.contains(n.node_id.as_str()))
        .map(|n| n.node_id.as_str())
        .collect();
    if prunable_nodes.is_empty() {
        return Ok(());
    }
    let live_panels: HashSet<(&str, &str)> = summary
        .panels
        .iter()
        .map(|p| (p.node_id.as_str(), p.panel_id.as_str()))
        .collect();
    let stale: Vec<(String, String)> = {
        let mut st = tx.prepare(SQL_DISMISSED)?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (nid, pid) = row?;
            if prunable_nodes.contains(nid.as_str()) && !live_panels.contains(&(nid.as_str(), pid.as_str())) {
                out.push((nid, pid));
            }
        }
        out
    };
    for (nid, pid) in stale {
        tx.execute(SQL_DEL_DISMISSED, [nid, pid])?;
    }
    Ok(())
}

fn record_hub_ack(tx: &Transaction<'_>, seq: u64) -> PubResult<u64> {
    let next_ack = meta_u64(tx, "acked_input_seq")?.max(seq);
    set_meta(tx, "acked_input_seq", &next_ack.to_string())?;
    tx.execute(SQL_ACK, params![sql_i64(next_ack)?])?;
    Ok(next_ack)
}

fn encode_env(payload: EnvelopePayload) -> PubResult<Vec<u8>> {
    encode_envelope(&SyncEnvelope { payload: Some(payload) }).map_err(Into::into)
}

fn insert_sb(tx: &Transaction<'_>, k: (&str, &str, u64), r: (usize, usize), sb: &VecDeque<String>) -> PubResult<()> {
    let mut st = tx.prepare_cached("INSERT OR REPLACE INTO cached_scrollback VALUES(?1,?2,?3,?4)")?;
    for (idx, line) in sb.iter().enumerate().take(r.1.min(sb.len())).skip(r.0) {
        st.execute(params![k.0, k.1, sql_i64(k.2.saturating_add(idx as u64))?, line])?;
    }
    Ok(())
}

fn meta_str(c: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    c.query_row("SELECT value FROM sub_meta WHERE key=?1", [key], |r| r.get(0))
        .optional()
}

fn meta_u64(conn: &Connection, key: &str) -> PubResult<u64> {
    Ok(meta_str(conn, key)?.and_then(|s| s.parse().ok()).unwrap_or(0))
}

fn set_meta(conn: &Connection, key: &str, val: &str) -> rusqlite::Result<usize> {
    conn.execute("INSERT OR REPLACE INTO sub_meta VALUES(?1,?2)", [key, val])
}

fn sql_i64(val: u64) -> PubResult<i64> {
    i64::try_from(val).map_err(|_| SyncError::Validation(ProtocolValidationError::InvalidPayload("sqlite_i64_range")))
}

fn from_i64(val: i64) -> u64 {
    u64::try_from(val).unwrap_or(0)
}

fn prepare_private_cache_file(path: &Path) -> PubResult<()> {
    let bad = |msg: &str| Err(SyncError::InvalidCache(format!("{msg}: '{}'", path.display())));
    if let Some(p) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        if std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink()) {
            return bad("refusing symlinked cache parent");
        }
        if !p.exists() {
            std::fs::create_dir_all(p)?;
            #[cfg(unix)]
            std::fs::set_permissions(p, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        }
    }
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        let regular = !meta.file_type().is_symlink() && meta.file_type().is_file();
        #[cfg(unix)]
        let m_ok = std::os::unix::fs::MetadataExt::mode(&meta).trailing_zeros() >= 6;
        #[cfg(not(unix))]
        let m_ok = true;
        return if regular && m_ok { Ok(()) } else { bad("unsafe") };
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let _ = opts.open(path)?;
    #[cfg(unix)]
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn dismissed_panels_persist_reopen_and_reset_on_store_id_change() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("sync-cache.sqlite");
        let mut cache = SyncSubscriberCache::open(&path, "dev-away", RetentionPolicy::default()).expect("open");

        let w1 = Welcome {
            store_id: "store-1".into(),
            ..Default::default()
        };
        assert!(!cache.apply_welcome(&w1).expect("welcome 1"));

        cache
            .apply_dismissed_ops(&[
                DismissedOp::Dismiss("home".into(), "panel-a".into()),
                DismissedOp::Dismiss("home".into(), "panel-b".into()),
                DismissedOp::Dismiss("invalid space".into(), "panel-c".into()),
            ])
            .expect("dismiss ops");
        drop(cache);

        let mut reopened = SyncSubscriberCache::open(&path, "dev-away", RetentionPolicy::default()).expect("reopen");
        let loaded = reopened.load_dismissed_panels().expect("load dismissed");
        assert_eq!(loaded.len(), 2);
        assert!(loaded.contains(&("home".into(), "panel-a".into())));
        assert!(loaded.contains(&("home".into(), "panel-b".into())));

        reopened
            .apply_dismissed_ops(&[DismissedOp::Reopen("home".into(), "panel-a".into())])
            .expect("reopen one");
        let loaded = reopened.load_dismissed_panels().expect("load after reopen");
        assert_eq!(loaded.len(), 1);
        assert!(loaded.contains(&("home".into(), "panel-b".into())));

        reopened
            .apply_dismissed_ops(&[DismissedOp::ReopenAll])
            .expect("reopen all");
        assert!(reopened.load_dismissed_panels().expect("empty").is_empty());

        reopened
            .apply_dismissed_ops(&[DismissedOp::Dismiss("home".into(), "panel-b".into())])
            .expect("dismiss again");
        let w2 = Welcome {
            store_id: "store-2".into(),
            ..Default::default()
        };
        assert!(reopened.apply_welcome(&w2).expect("welcome 2"));
        assert!(
            reopened
                .load_dismissed_panels()
                .expect("cleared on store reset")
                .is_empty()
        );
    }

    #[test]
    fn load_dismissed_panels_ignores_untrusted_malformed_sqlite_rows() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("sync-cache-bad.sqlite");
        let cache = SyncSubscriberCache::open(&path, "dev-away", RetentionPolicy::default()).expect("open");
        cache
            .0
            .execute("INSERT INTO dismissed_panels VALUES ('bad id', 'p1')", [])
            .expect("raw insert bad");
        cache
            .0
            .execute("INSERT INTO dismissed_panels VALUES ('home', 'p2')", [])
            .expect("raw insert good");

        let loaded = cache.load_dismissed_panels().expect("load");
        assert_eq!(loaded.len(), 1);
        assert!(loaded.contains(&("home".into(), "p2".into())));
    }

    #[test]
    fn save_board_summary_prunes_stale_dismissed_panels_for_online_nodes_only() {
        use horizon_sync_protocol::{NodeSummary, PanelSummary};

        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("sync-cache-prune.sqlite");
        let mut cache = SyncSubscriberCache::open(&path, "dev-away", RetentionPolicy::default()).expect("open");
        cache
            .apply_dismissed_ops(&[
                DismissedOp::Dismiss("home-a".into(), "live-p".into()),
                DismissedOp::Dismiss("home-a".into(), "gone-p".into()),
                DismissedOp::Dismiss("home-b".into(), "offline-p".into()),
            ])
            .expect("seed dismissed");

        let empty_online = BoardSummary {
            store_id: "store-1".into(),
            board_rev: 1,
            nodes: vec![
                NodeSummary {
                    node_id: "home-a".into(),
                    display_name: "Home A".into(),
                    online: true,
                    ..Default::default()
                },
                NodeSummary {
                    node_id: "home-b".into(),
                    display_name: "Home B".into(),
                    online: false,
                    ..Default::default()
                },
            ],
            panels: Vec::new(),
            ..Default::default()
        };
        cache.save_board_summary(&empty_online, &[]).expect("empty online");
        assert_eq!(
            cache.load_dismissed_panels().expect("preserved during restart").len(),
            3,
            "online node with empty panel catalog must not prune dismissals during restart"
        );

        let mut summary = empty_online;
        summary.board_rev = 2;
        summary.panels = vec![PanelSummary {
            node_id: "home-a".into(),
            workspace_id: "w1".into(),
            panel_id: "live-p".into(),
            ..Default::default()
        }];
        cache.save_board_summary(&summary, &[]).expect("save summary");

        let remaining = cache.load_dismissed_panels().expect("load after prune");
        assert!(remaining.contains(&("home-a".into(), "live-p".into())));
        assert!(!remaining.contains(&("home-a".into(), "gone-p".into())));
        assert!(
            remaining.contains(&("home-b".into(), "offline-p".into())),
            "offline node dismissals must not be pruned prematurely"
        );
    }
}
