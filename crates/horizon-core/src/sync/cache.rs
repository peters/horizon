use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::time::Duration;

use horizon_sync_protocol::{
    BoardSummary, ClientInput, ClientInputPayload, DeviceRole, EnvelopePayload, InputAck, InputOutcome, InputStatus,
    LineLogBatch, MAX_PENDING_INPUTS_PER_DEVICE, PanelMirrorState, ProtocolValidationError, RetentionPolicy,
    SyncEnvelope, Welcome, authorize_input_for_role, decode_and_sanitize_envelope, effective_input_ttl_ms,
    encode_envelope, is_input_expired, validate_sync_id,
};
use rusqlite::{Connection, OptionalExtension as _, Transaction, TransactionBehavior, params};

use super::{PubResult, SyncError};

const SCHEMA_SQL: &str = "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA temp_store=MEMORY; CREATE TABLE IF NOT EXISTS sub_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID; CREATE TABLE IF NOT EXISTS cached_board (singleton INTEGER PRIMARY KEY CHECK (singleton=1), store_id TEXT NOT NULL, proto BLOB NOT NULL); CREATE TABLE IF NOT EXISTS cached_panels (node_id TEXT NOT NULL, panel_id TEXT NOT NULL, epoch INTEGER NOT NULL, base_line_no INTEGER NOT NULL, tail_line_no INTEGER NOT NULL, screen_rev INTEGER NOT NULL, screen_proto BLOB, PRIMARY KEY (node_id, panel_id)) WITHOUT ROWID; CREATE TABLE IF NOT EXISTS cached_scrollback (node_id TEXT NOT NULL, panel_id TEXT NOT NULL, line_no INTEGER NOT NULL, ansi TEXT NOT NULL, PRIMARY KEY (node_id, panel_id, line_no)) WITHOUT ROWID; CREATE TABLE IF NOT EXISTS input_outbox (input_seq INTEGER PRIMARY KEY, device_id TEXT NOT NULL, target_node_id TEXT NOT NULL, target_panel_id TEXT NOT NULL, created_at_ms INTEGER NOT NULL, ttl_ms INTEGER NOT NULL, acked INTEGER NOT NULL DEFAULT 0, outcome INTEGER, detail TEXT NOT NULL DEFAULT '', input_proto BLOB);";
const SQL_RECORDS: &str = "SELECT input_seq, device_id, target_node_id, target_panel_id, created_at_ms, ttl_ms, acked, outcome, detail FROM input_outbox ORDER BY input_seq ASC";
const SQL_PANELS: &str = "SELECT node_id, panel_id, epoch, base_line_no, tail_line_no, screen_proto FROM cached_panels";
const SQL_LINES: &str = "SELECT ansi FROM cached_scrollback WHERE node_id=?1 AND panel_id=?2 AND line_no>=?3 AND line_no<?4 ORDER BY line_no ASC";
const SQL_INS_SB: &str = "INSERT OR REPLACE INTO cached_scrollback VALUES (?1, ?2, ?3, ?4)";
const SQL_INS_PANEL: &str = "INSERT OR REPLACE INTO cached_panels VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)";
const SQL_INS_OUTBOX: &str = "INSERT INTO input_outbox VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, NULL, '', ?7)";
const SQL_INS_BOARD: &str = "INSERT OR REPLACE INTO cached_board VALUES (1, ?1, ?2)";
const SQL_DEL_PANEL: &str = "DELETE FROM cached_panels WHERE node_id=?1 AND panel_id=?2";
const SQL_DEL_SB: &str = "DELETE FROM cached_scrollback WHERE node_id=?1 AND panel_id=?2";
const SQL_TRIM: &str = "DELETE FROM cached_scrollback WHERE node_id=?1 AND panel_id=?2 AND (line_no<?3 OR line_no>=?4)";
const SQL_UNACKED: &str = "SELECT input_proto FROM input_outbox WHERE outcome IS NULL AND acked=0 ORDER BY input_seq";
const SQL_EXP: &str = "UPDATE input_outbox SET outcome=?1, detail='expired before delivery', input_proto=NULL WHERE outcome IS NULL AND acked=0 AND created_at_ms+ttl_ms<?2";
const SQL_PRUNE: &str = "DELETE FROM input_outbox WHERE outcome IS NOT NULL AND input_seq NOT IN (SELECT input_seq FROM input_outbox WHERE outcome IS NOT NULL ORDER BY input_seq DESC LIMIT 256)";
const SQL_ACK: &str = "UPDATE input_outbox SET acked=1 WHERE outcome IS NULL AND input_seq<=?1";
const SQL_STATUS: &str = "UPDATE input_outbox SET acked=1, outcome=?1, detail=?2, input_proto=NULL WHERE input_seq=?3";
const SQL_META_SET: &str = "INSERT OR REPLACE INTO sub_meta VALUES (?1, ?2)";

type PanelMap = HashMap<(String, String), PanelMirrorState>;
type InpCtx = (DeviceRole, u32, u64);
pub(super) type HydratedCache = (Option<String>, Option<BoardSummary>, PanelMap);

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
        if let Some(prev) = meta_str(&tx, "device_id")? {
            if prev != device_id {
                return Err(SyncError::InvalidCache("cache device_id mismatch".into()));
            }
        } else {
            set_meta(&tx, "device_id", device_id)?;
            set_meta(&tx, "acked_input_seq", "0")?;
            set_meta(&tx, "next_input_seq", "1")?;
        }
        tx.commit()?;
        Ok(Self(conn, device_id.into(), retention))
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
        Ok((store_id, board, mirrors))
    }

    pub(super) fn apply_welcome(&mut self, welcome: &Welcome) -> PubResult<bool> {
        validate_sync_id(&welcome.store_id, "store_id")?;
        let tx = imm_tx(&mut self.0)?;
        let prev_s = meta_str(&tx, "store_id")?;
        let changed = prev_s.as_deref().is_some_and(|s| s != welcome.store_id);
        if changed {
            tx.execute_batch("DELETE FROM cached_board; DELETE FROM cached_panels; DELETE FROM cached_scrollback; DELETE FROM input_outbox;")?;
            set_meta(&tx, "acked_input_seq", "0")?;
            set_meta(&tx, "next_input_seq", "1")?;
        }
        set_meta(&tx, "store_id", &welcome.store_id)?;
        let cur_acked = record_hub_ack(&tx, welcome.acked_input_seq)?;
        let cur_next = meta_u64(&tx, "next_input_seq")?.max(cur_acked.saturating_add(1));
        set_meta(&tx, "next_input_seq", &cur_next.to_string())?;
        tx.commit()?;
        Ok(changed)
    }

    pub(super) fn save_board_summary(&mut self, summary: &BoardSummary) -> PubResult<()> {
        let proto = encode_env(EnvelopePayload::BoardSummary(summary.clone()))?;
        let tx = imm_tx(&mut self.0)?;
        if !summary.store_id.is_empty() {
            set_meta(&tx, "store_id", &summary.store_id)?;
        }
        tx.execute(SQL_INS_BOARD, params![summary.store_id, proto])?;
        let mut st = tx.prepare("SELECT node_id, panel_id FROM cached_panels")?;
        let q = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let keys: Vec<(String, String)> = q.collect::<Result<_, _>>()?;
        drop(st);
        for (nid, pid) in keys {
            let gone = summary.nodes.iter().any(|n| n.node_id == nid)
                && !summary.panels.iter().any(|p| p.node_id == nid && p.panel_id == pid);
            if gone {
                tx.execute(SQL_DEL_PANEL, params![nid, pid])?;
                tx.execute(SQL_DEL_SB, params![nid, pid])?;
            }
        }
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

    pub(super) fn enqueue(&mut self, c: InpCtx, dst: (&str, &str), p: ClientInputPayload) -> PubResult<ClientInput> {
        self.expire_stale_inputs(c.2)?;
        let dev = self.1.clone();
        let tx = imm_tx(&mut self.0)?;
        let c_sql = "SELECT COUNT(*) FROM input_outbox WHERE outcome IS NULL";
        let pending: i64 = tx.query_row(c_sql, [], |r| r.get(0))?;
        if usize::try_from(pending).unwrap_or(usize::MAX) >= MAX_PENDING_INPUTS_PER_DEVICE {
            return Err(SyncError::OutboxFull);
        }
        let seq = meta_u64(&tx, "next_input_seq")?.max(1);
        let next_seq = seq.checked_add(1).ok_or(SyncError::OutboxFull)?;
        let mut raw = ClientInput::default();
        (raw.device_id, raw.input_seq, raw.created_at_ms) = (dev, seq, c.2);
        (raw.target_node_id, raw.target_panel_id) = (dst.0.into(), dst.1.into());
        (raw.ttl_ms, raw.payload) = (effective_input_ttl_ms(c.1), Some(p));
        let raw_bytes = encode_env(EnvelopePayload::ClientInput(raw))?;
        let bad = ProtocolValidationError::InvalidPayload("client_input");
        let Some(EnvelopePayload::ClientInput(clean)) = decode_and_sanitize_envelope(&raw_bytes)?.payload else {
            return Err(SyncError::Validation(bad));
        };
        if c.0 != DeviceRole::Unspecified {
            authorize_input_for_role(c.0, &clean)?;
        }
        let _ = sql_i64(clean.created_at_ms.saturating_add(u64::from(clean.ttl_ms)))?;
        let blob = encode_env(EnvelopePayload::ClientInput(clean.clone()))?;
        let (seq_i, ts_i) = (sql_i64(clean.input_seq)?, sql_i64(clean.created_at_ms)?);
        let (d, tn, tp) = (&clean.device_id, &clean.target_node_id, &clean.target_panel_id);
        tx.execute(
            SQL_INS_OUTBOX,
            params![seq_i, d, tn, tp, ts_i, i64::from(clean.ttl_ms), blob],
        )?;
        set_meta(&tx, "next_input_seq", &next_seq.to_string())?;
        tx.execute(SQL_PRUNE, [])?;
        tx.commit()?;
        Ok(clean)
    }

    pub(super) fn expire_stale_inputs(&mut self, now_ms: u64) -> PubResult<()> {
        let tx = imm_tx(&mut self.0)?;
        tx.execute(SQL_EXP, params![InputOutcome::Expired as i32, sql_i64(now_ms)?])?;
        tx.commit().map_err(Into::into)
    }

    pub(super) fn collect_unacked_replay(&mut self, now_ms: u64) -> PubResult<Vec<ClientInput>> {
        self.expire_stale_inputs(now_ms)?;
        let mut st = self.0.prepare(SQL_UNACKED)?;
        let blobs: Vec<Option<Vec<u8>>> = st.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
        let mut out = Vec::new();
        for bytes in blobs.into_iter().flatten() {
            if let Some(EnvelopePayload::ClientInput(inp)) = decode_and_sanitize_envelope(&bytes)?.payload
                && !is_input_expired(inp.created_at_ms, inp.ttl_ms, now_ms)
            {
                out.push(inp);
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

    pub(super) fn apply_input_status(&mut self, status: &InputStatus) -> PubResult<()> {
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

    pub(super) fn input_records(&self) -> PubResult<Vec<SyncInputRecord>> {
        let mut st = self.0.prepare(SQL_RECORDS)?;
        let rows = st.query_map([], |r| {
            let mut rec = SyncInputRecord::default();
            (rec.input_seq, rec.device_id) = (from_i64(r.get(0)?), r.get(1)?);
            (rec.target_node_id, rec.target_panel_id) = (r.get(2)?, r.get(3)?);
            (rec.created_at_ms, rec.acked, rec.detail) = (from_i64(r.get(4)?), r.get::<_, i64>(6)? != 0, r.get(8)?);
            rec.ttl_ms = u32::try_from(r.get::<_, i64>(5)?.max(0)).unwrap_or(0);
            let o = r.get::<_, Option<i32>>(7)?.and_then(|v| InputOutcome::try_from(v).ok());
            rec.outcome = o.filter(|&v| v != InputOutcome::Unspecified);
            Ok(rec)
        })?;
        rows.collect::<Result<_, _>>().map_err(Into::into)
    }
}

fn imm_tx(conn: &mut Connection) -> PubResult<Transaction<'_>> {
    let b = TransactionBehavior::Immediate;
    conn.transaction_with_behavior(b).map_err(Into::into)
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
    let mut st = tx.prepare_cached(SQL_INS_SB)?;
    for (idx, line) in sb.iter().enumerate().take(r.1.min(sb.len())).skip(r.0) {
        st.execute(params![k.0, k.1, sql_i64(k.2.saturating_add(idx as u64))?, line])?;
    }
    Ok(())
}

fn meta_str(conn: &Connection, key: &str) -> PubResult<Option<String>> {
    let q = conn.query_row("SELECT value FROM sub_meta WHERE key=?1", [key], |r| r.get(0));
    q.optional().map_err(Into::into)
}

fn meta_u64(conn: &Connection, key: &str) -> PubResult<u64> {
    Ok(meta_str(conn, key)?.and_then(|s| s.parse().ok()).unwrap_or(0))
}

fn set_meta(conn: &Connection, key: &str, val: &str) -> PubResult<()> {
    conn.execute(SQL_META_SET, [key, val]).map(|_| ()).map_err(Into::into)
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
        let ok = regular && std::os::unix::fs::MetadataExt::mode(&meta).trailing_zeros() >= 6;
        #[cfg(not(unix))]
        let ok = regular;
        if !ok {
            return bad("unsafe cache path or permissions");
        }
        return Ok(());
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
