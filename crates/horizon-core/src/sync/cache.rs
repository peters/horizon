use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::time::Duration;

use horizon_sync_protocol::{
    BoardSummary, ClientInput, ClientInputPayload, DeviceRole, EnvelopePayload, InputAck, InputOutcome, InputStatus,
    LineLogBatch, PRUNED_INPUT_STATUS_DETAIL, PanelMirrorState, ProtocolValidationError, RetentionPolicy, SyncEnvelope,
    Welcome, authorize_input_for_role, decode_and_sanitize_envelope, effective_input_ttl_ms, encode_envelope,
    is_conversation_desktop_id, is_input_expired, validate_sync_id,
};
use rusqlite::{Connection, OptionalExtension as _, Transaction, TransactionBehavior, params};

use super::{PubResult, SyncError};
use crate::terminal::MirrorUpdate;

pub(super) const MAX_DISMISSED_PANELS: usize = 1_024;
// This local history entry is distinct from NULL (pending) and from every wire outcome.
const PRUNED_INPUT_OUTCOME: i32 = -1;

const SCHEMA_SQL: &str = "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA temp_store=MEMORY; CREATE TABLE IF NOT EXISTS sub_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID; CREATE TABLE IF NOT EXISTS cached_board (singleton INTEGER PRIMARY KEY CHECK (singleton=1), store_id TEXT NOT NULL, proto BLOB NOT NULL); CREATE TABLE IF NOT EXISTS cached_panels (node_id TEXT NOT NULL, panel_id TEXT NOT NULL, epoch INTEGER NOT NULL, base_line_no INTEGER NOT NULL, tail_line_no INTEGER NOT NULL, screen_rev INTEGER NOT NULL, screen_proto BLOB, PRIMARY KEY (node_id, panel_id)) WITHOUT ROWID; CREATE TABLE IF NOT EXISTS cached_scrollback (node_id TEXT NOT NULL, panel_id TEXT NOT NULL, line_no INTEGER NOT NULL, ansi TEXT NOT NULL, PRIMARY KEY (node_id, panel_id, line_no)) WITHOUT ROWID; CREATE TABLE IF NOT EXISTS input_outbox (input_seq INTEGER PRIMARY KEY, device_id TEXT NOT NULL, target_node_id TEXT NOT NULL, target_panel_id TEXT NOT NULL, created_at_ms INTEGER NOT NULL, ttl_ms INTEGER NOT NULL, acked INTEGER NOT NULL DEFAULT 0, outcome INTEGER, detail TEXT NOT NULL DEFAULT '', input_proto BLOB); CREATE TABLE IF NOT EXISTS dismissed_panels (node_id TEXT NOT NULL, panel_id TEXT NOT NULL, PRIMARY KEY (node_id, panel_id)) WITHOUT ROWID;";
const SQL_RECORDS: &str = "SELECT input_seq, device_id, target_node_id, target_panel_id, created_at_ms, ttl_ms, acked, outcome, detail FROM input_outbox ORDER BY input_seq ASC";
const SQL_PANELS: &str =
    "SELECT node_id, panel_id, epoch, base_line_no, tail_line_no, screen_rev, screen_proto FROM cached_panels";
const SQL_DISMISSED: &str = "SELECT node_id, panel_id FROM dismissed_panels";
const SQL_INS_DISMISSED: &str = "INSERT OR IGNORE INTO dismissed_panels VALUES (?1, ?2)";
const SQL_DEL_DISMISSED: &str = "DELETE FROM dismissed_panels WHERE node_id=?1 AND panel_id=?2";
const SQL_LINES: &str = "SELECT ansi FROM cached_scrollback WHERE node_id=?1 AND panel_id=?2 AND line_no>=?3 AND line_no<?4 ORDER BY line_no ASC";
const SQL_INS_PANEL: &str = "INSERT OR REPLACE INTO cached_panels VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)";
const SQL_UPD_PANEL_RANGE: &str =
    "UPDATE cached_panels SET base_line_no=?3, tail_line_no=?4 WHERE node_id=?1 AND panel_id=?2";
const SQL_INS_OUTBOX: &str = "INSERT OR IGNORE INTO input_outbox VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, NULL, '', ?7)";
const SQL_INS_BOARD: &str = "INSERT OR REPLACE INTO cached_board VALUES (1, ?1, ?2)";
const SQL_DEL_SB: &str = "DELETE FROM cached_scrollback WHERE node_id=?1 AND panel_id=?2";
const SQL_TRIM_BEFORE: &str = "DELETE FROM cached_scrollback WHERE node_id=?1 AND panel_id=?2 AND line_no<?3";
const SQL_TRIM_AFTER: &str = "DELETE FROM cached_scrollback WHERE node_id=?1 AND panel_id=?2 AND line_no>=?3";
const SQL_PANEL_HEADER: &str =
    "SELECT epoch, base_line_no, tail_line_no, screen_rev FROM cached_panels WHERE node_id=?1 AND panel_id=?2";
const SQL_UNACKED: &str =
    "SELECT input_seq, input_proto FROM input_outbox WHERE outcome IS NULL AND acked=0 ORDER BY input_seq";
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
pub(super) type PersistedPanelStamp = (u64, u64, u64, u64);
type PersistedPanelMap = HashMap<(String, String), PersistedPanelStamp>;
/// Keep an ordered record for every input. A single-use action is only available to
/// the live flush that staged it. Neither a retry nor a restart can load it.
pub(super) struct StagedInput {
    pub input: ClientInput,
    pub live_generation: Option<u64>,
}

impl StagedInput {
    pub fn new(input: ClientInput, live_generation: Option<u64>) -> Self {
        Self { input, live_generation }
    }
}

pub(super) type PrepCtx<'a> = (&'a str, DeviceRole, u64, u32, u64);
pub(super) type OutboxSnap = (u64, Vec<SyncInputRecord>);
pub(super) type HydratedCache = (Option<String>, Option<BoardSummary>, PanelMap, OutboxSnap);

pub(super) enum CachePanelWrite {
    NoOp,
    FromMirrorUpdate {
        expected_prev: PersistedPanelStamp,
        screen_changed: bool,
    },
    Delta {
        expected_prev: PersistedPanelStamp,
        prepended: Vec<String>,
        appended_start: u64,
        appended: Vec<String>,
        screen: Option<horizon_sync_protocol::ScreenSnapshot>,
        screen_changed: bool,
    },
    ReplaceAll {
        lines: Vec<String>,
        screen: Option<horizon_sync_protocol::ScreenSnapshot>,
    },
}

pub(super) fn build_cache_panel_write(
    prev_persisted: Option<PersistedPanelStamp>,
    upd: &MirrorUpdate,
    state: &PanelMirrorState,
) -> CachePanelWrite {
    let after = (upd.after.epoch, upd.after.base, upd.after.tail, upd.after.screen_rev);
    if prev_persisted == Some(after) {
        return CachePanelWrite::NoOp;
    }
    if let Some(prev @ (p_ep, pb, pt, p_srev)) = prev_persisted
        && p_ep == upd.after.epoch
        && upd.after.epoch > 0
    {
        if upd.incremental_eligible && (pb, pt, p_srev) == (upd.before.base, upd.before.tail, upd.before.screen_rev) {
            return CachePanelWrite::FromMirrorUpdate {
                expected_prev: prev,
                screen_changed: upd.after.screen_rev != p_srev,
            };
        }
        let sb = state.scrollback();
        let pre = usize::try_from(pb.min(upd.after.tail).saturating_sub(upd.after.base))
            .unwrap_or(0)
            .min(sb.len());
        let app_start = pt.max(upd.after.base);
        let app_idx = usize::try_from(app_start.saturating_sub(upd.after.base))
            .unwrap_or(sb.len())
            .min(sb.len());
        let screen_changed = upd.after.screen_rev != p_srev;
        let screen = screen_changed.then(|| state.screen().cloned()).flatten();
        return CachePanelWrite::Delta {
            expected_prev: prev,
            prepended: sb.range(..pre).cloned().collect(),
            appended_start: app_start,
            appended: sb.range(app_idx..).cloned().collect(),
            screen,
            screen_changed,
        };
    }
    CachePanelWrite::ReplaceAll {
        lines: state.scrollback().iter().cloned().collect(),
        screen: state.screen().cloned(),
    }
}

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
pub struct SyncSubscriberCache(Connection, String, RetentionPolicy, PersistedPanelMap);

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
        refuse_legacy_desktop_inputs(&tx)?;
        tx.commit()?;
        Ok(Self(conn, device_id.into(), retention, HashMap::new()))
    }

    pub(super) fn persisted_panel_stamp(&self, key: &(String, String)) -> Option<PersistedPanelStamp> {
        self.3.get(key).copied()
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

    pub(super) fn load_snapshot(&mut self) -> PubResult<HydratedCache> {
        let store_id = meta_str(&self.0, "store_id")?;
        let b_sql = "SELECT proto FROM cached_board WHERE singleton=1";
        let raw: Option<Vec<u8>> = self.0.query_row(b_sql, [], |r| r.get(0)).optional()?;
        let mut board = None;
        if let Some(b) = raw
            && let Some(EnvelopePayload::BoardSummary(mut s)) = decode_and_sanitize_envelope(&b)?.payload
        {
            s.nodes.iter_mut().for_each(|n| {
                n.online = false;
                n.health = None;
                n.desktops.clear();
                n.run_id = 0;
            });
            board = Some(s);
        }
        let mut p_st = self.0.prepare(SQL_PANELS)?;
        let q_p = p_st.query_map([], |r| {
            let k = (r.get::<_, String>(0)?, r.get::<_, String>(1)?);
            let p = (
                from_i64(r.get(2)?),
                from_i64(r.get(3)?),
                from_i64(r.get(4)?),
                from_i64(r.get(5)?),
            );
            Ok((k, p, r.get::<_, Option<Vec<u8>>>(6)?))
        })?;
        let rows: Vec<_> = q_p.collect::<Result<_, _>>()?;
        let mut mirrors = HashMap::with_capacity(rows.len());
        let mut persisted = HashMap::with_capacity(rows.len());
        let mut l_st = self.0.prepare(SQL_LINES)?;
        for ((nid, pid), (ep, base, tail, srev), scr_blob) in rows {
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
            if (m.epoch(), m.base_line_no(), m.tail_line_no(), m.known_screen_rev()) == (ep, base, tail, srev) {
                persisted.insert((nid.clone(), pid.clone()), (ep, base, tail, srev));
            }
            mirrors.insert((nid, pid), m);
        }
        drop(l_st);
        drop(p_st);
        self.3 = persisted;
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
        tx.execute(
            "UPDATE input_outbox SET outcome=?1, detail='connection ended before acknowledgement' WHERE outcome IS NULL AND acked=0 AND input_proto IS NULL",
            [InputOutcome::Expired as i32],
        )?;
        let cur_next = meta_u64(&tx, "next_input_seq")?.max(cur_acked.saturating_add(1));
        set_meta(&tx, "next_input_seq", &cur_next.to_string())?;
        tx.commit()?;
        if changed {
            self.3.clear();
        }
        Ok(changed)
    }

    pub(super) fn save_board_summary(&mut self, summary: &BoardSummary, gone: &[(String, String)]) -> PubResult<()> {
        let mut clean = summary.clone();
        clean.nodes.iter_mut().for_each(|n| n.run_id = 0);
        let proto = encode_env(EnvelopePayload::BoardSummary(clean))?;
        let tx = imm_tx(&mut self.0)?;
        let sid = &summary.store_id;
        let _ = (!sid.is_empty()).then(|| set_meta(&tx, "store_id", sid)).transpose()?;
        tx.execute(SQL_INS_BOARD, params![summary.store_id, proto])?;
        for (nid, pid) in gone {
            tx.execute("DELETE FROM cached_panels WHERE node_id=?1 AND panel_id=?2", [nid, pid])?;
            tx.execute(SQL_DEL_SB, [nid, pid])?;
        }
        prune_stale_dismissed_rows(&tx, summary)?;
        tx.commit()?;
        for key in gone {
            self.3.remove(key);
        }
        Ok(())
    }

    pub(super) fn persist_panel_write(
        &mut self,
        (nid, pid): (&str, &str),
        upd: &MirrorUpdate,
        write: &CachePanelWrite,
    ) -> PubResult<bool> {
        if matches!(write, CachePanelWrite::NoOp) {
            return Ok(true);
        }
        let (ep, base, tail, srev) = (upd.after.epoch, upd.after.base, upd.after.tail, upd.after.screen_rev);
        let (ep_i, base_i, tail_i, srev_i) = (sql_i64(ep)?, sql_i64(base)?, sql_i64(tail)?, sql_i64(srev)?);
        let res: PubResult<bool> = (|| {
            let tx = imm_tx(&mut self.0)?;
            match write {
                CachePanelWrite::NoOp => return Ok(true),
                CachePanelWrite::FromMirrorUpdate {
                    expected_prev,
                    screen_changed,
                } => {
                    if query_panel_header(&tx, nid, pid)? != Some(*expected_prev) {
                        return Ok(false);
                    }
                    if (expected_prev.1, expected_prev.2) != (base, tail) {
                        trim_scrollback(&tx, nid, pid, base_i, tail_i)?;
                        insert_slice(&tx, nid, pid, upd.before.tail, &upd.appended)?;
                    }
                    if *screen_changed {
                        let scr_blob = encode_stamped_screen(upd.screen.as_ref(), base, tail)?;
                        tx.execute(SQL_INS_PANEL, params![nid, pid, ep_i, base_i, tail_i, srev_i, scr_blob])?;
                    } else {
                        tx.execute(SQL_UPD_PANEL_RANGE, params![nid, pid, base_i, tail_i])?;
                    }
                }
                CachePanelWrite::Delta {
                    expected_prev,
                    prepended,
                    appended_start,
                    appended,
                    screen,
                    screen_changed,
                } => {
                    if query_panel_header(&tx, nid, pid)? != Some(*expected_prev) {
                        return Ok(false);
                    }
                    if (expected_prev.1, expected_prev.2) != (base, tail) {
                        trim_scrollback(&tx, nid, pid, base_i, tail_i)?;
                        insert_slice(&tx, nid, pid, base, prepended)?;
                        insert_slice(&tx, nid, pid, *appended_start, appended)?;
                    }
                    if *screen_changed {
                        let scr_blob = encode_stamped_screen(screen.as_ref(), base, tail)?;
                        tx.execute(SQL_INS_PANEL, params![nid, pid, ep_i, base_i, tail_i, srev_i, scr_blob])?;
                    } else {
                        tx.execute(SQL_UPD_PANEL_RANGE, params![nid, pid, base_i, tail_i])?;
                    }
                }
                CachePanelWrite::ReplaceAll { lines, screen } => {
                    tx.execute(SQL_DEL_SB, params![nid, pid])?;
                    insert_slice(&tx, nid, pid, base, lines)?;
                    let scr_blob = encode_stamped_screen(screen.as_ref(), base, tail)?;
                    tx.execute(SQL_INS_PANEL, params![nid, pid, ep_i, base_i, tail_i, srev_i, scr_blob])?;
                }
            }
            tx.commit()?;
            Ok(true)
        })();
        match res {
            Ok(true) => {
                self.3.insert((nid.into(), pid.into()), (ep, base, tail, srev));
                Ok(true)
            }
            Ok(false) => {
                self.3.remove(&(nid.to_string(), pid.to_string()));
                Ok(false)
            }
            Err(err) => {
                self.3.remove(&(nid.to_string(), pid.to_string()));
                Err(err)
            }
        }
    }

    pub(super) fn persist_panel_delta(&mut self, (nid, pid): (&str, &str), st: &PanelMirrorState) -> PubResult<()> {
        let (ep, base, tail, srev) = (st.epoch(), st.base_line_no(), st.tail_line_no(), st.known_screen_rev());
        let (ep_i, base_i, tail_i, srev_i) = (sql_i64(ep)?, sql_i64(base)?, sql_i64(tail)?, sql_i64(srev)?);
        let scr_blob = encode_stamped_screen(st.screen(), base, tail)?;
        let sb = st.scrollback();
        let res: PubResult<()> = (|| {
            let tx = imm_tx(&mut self.0)?;
            let prev = query_panel_header(&tx, nid, pid)?.map(|(p_ep, pb, pt, _)| (p_ep, pb, pt));
            if prev != Some((ep, base, tail)) {
                if let Some((p_ep, pb, pt)) = prev
                    && ep == p_ep
                    && pt <= tail
                {
                    trim_scrollback(&tx, nid, pid, base_i, tail_i)?;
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
        })();
        match res {
            Ok(()) => {
                self.3.insert((nid.into(), pid.into()), (ep, base, tail, srev));
                Ok(())
            }
            Err(err) => {
                self.3.remove(&(nid.to_string(), pid.to_string()));
                Err(err)
            }
        }
    }

    pub(super) fn persist_inputs(&mut self, inputs: &[StagedInput], now_ms: u64) -> PubResult<()> {
        let tx = imm_tx(&mut self.0)?;
        tx.execute(SQL_EXP, params![InputOutcome::Expired as i32, sql_i64(now_ms)?])?;
        for StagedInput {
            input: clean,
            live_generation,
        } in inputs
        {
            let blob = live_generation
                .is_none()
                .then(|| encode_env(EnvelopePayload::ClientInput(clean.clone())))
                .transpose()?;
            let (seq_i, ts_i) = (sql_i64(clean.input_seq)?, sql_i64(clean.created_at_ms)?);
            let (d, tn, tp) = (&clean.device_id, &clean.target_node_id, &clean.target_panel_id);
            let ttl_i = i64::from(clean.ttl_ms);
            tx.execute(SQL_INS_OUTBOX, params![seq_i, d, tn, tp, ts_i, ttl_i, blob])?;
        }
        if let Some(last) = inputs.last() {
            let next_seq = meta_u64(&tx, "next_input_seq")?.max(last.input.input_seq.saturating_add(1));
            set_meta(&tx, "next_input_seq", &next_seq.to_string())?;
        }
        tx.execute(SQL_PRUNE, [])?;
        tx.commit().map_err(Into::into)
    }

    pub(super) fn collect_unacked_replay(&mut self, now_ms: u64, fresh: &[StagedInput]) -> PubResult<Vec<ClientInput>> {
        self.persist_inputs(&[], now_ms)?;
        let mut st = self.0.prepare(SQL_UNACKED)?;
        let mut rows = st.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let input = if let Some(bytes) = row.get::<_, Option<Vec<u8>>>(1)? {
                let Some(EnvelopePayload::ClientInput(input)) = decode_and_sanitize_envelope(&bytes)?.payload else {
                    continue;
                };
                input
            } else {
                let seq = from_i64(row.get(0)?);
                let Some(item) = fresh
                    .iter()
                    .find(|i| i.live_generation.is_some() && i.input.input_seq == seq)
                else {
                    continue;
                };
                item.input.clone()
            };
            if !is_input_expired(input.created_at_ms, input.ttl_ms, now_ms) {
                out.push(input);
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

// An old desktop row would fail envelope validation and prevent unrelated replay.
// Keep the sequence and local refusal without claiming a hub acknowledgment.
fn refuse_legacy_desktop_inputs(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    let mut retired = Vec::new();
    {
        let mut pending =
            tx.prepare("SELECT input_seq, target_panel_id FROM input_outbox WHERE outcome IS NULL AND acked=0")?;
        let mut rows = pending.query([])?;
        while let Some(row) = rows.next()? {
            if is_conversation_desktop_id(&row.get::<_, String>(1)?) {
                retired.push(row.get::<_, i64>(0)?);
            }
        }
    }
    for seq in retired {
        tx.execute(
            "UPDATE input_outbox SET outcome=?1, detail='desktop relay retired', input_proto=NULL WHERE input_seq=?2",
            params![InputOutcome::Refused as i32, seq],
        )?;
    }
    Ok(())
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

fn encode_stamped_screen(
    screen: Option<&horizon_sync_protocol::ScreenSnapshot>,
    base: u64,
    tail: u64,
) -> PubResult<Option<Vec<u8>>> {
    let Some(mut s) = screen.cloned() else {
        return Ok(None);
    };
    (s.base_line_no, s.tail_line_no) = (base, tail);
    encode_env(EnvelopePayload::ScreenSnapshot(s)).map(Some)
}

fn query_panel_header(tx: &Transaction<'_>, nid: &str, pid: &str) -> rusqlite::Result<Option<PersistedPanelStamp>> {
    tx.query_row(SQL_PANEL_HEADER, params![nid, pid], |r| {
        Ok((
            from_i64(r.get(0)?),
            from_i64(r.get(1)?),
            from_i64(r.get(2)?),
            from_i64(r.get(3)?),
        ))
    })
    .optional()
}

fn trim_scrollback(tx: &Transaction<'_>, nid: &str, pid: &str, base_i: i64, tail_i: i64) -> rusqlite::Result<()> {
    tx.execute(SQL_TRIM_BEFORE, params![nid, pid, base_i])?;
    tx.execute(SQL_TRIM_AFTER, params![nid, pid, tail_i])?;
    Ok(())
}

fn insert_slice(tx: &Transaction<'_>, nid: &str, pid: &str, start_line_no: u64, lines: &[String]) -> PubResult<()> {
    if lines.is_empty() {
        return Ok(());
    }
    let mut st = tx.prepare_cached("INSERT OR REPLACE INTO cached_scrollback VALUES(?1,?2,?3,?4)")?;
    for (idx, line) in lines.iter().enumerate() {
        st.execute(params![
            nid,
            pid,
            sql_i64(start_line_no.saturating_add(idx as u64))?,
            line
        ])?;
    }
    Ok(())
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
    fn sync_direct_desktop_subscriber_refuses_retired_actions_after_upgrade() {
        use horizon_sync_protocol::{DeviceAction, DeviceActionKind, DeviceTextAction};

        const RETIRED: &str = "desktop-stream-11111111-1111-4111-8111-111111111111";
        const DIRECT: &str = "desktop-direct-11111111-1111-4111-8111-111111111111";
        let dir = tempdir().expect("private cache");
        let path = dir.path().join("away.sqlite");
        let open = || SyncSubscriberCache::open(&path, "viewer", RetentionPolicy::default()).expect("open cache");
        let row = |seq, panel: &str| {
            let action = DeviceAction {
                action: Some(DeviceActionKind::Text(DeviceTextAction { text: "sample".into() })),
            };
            let input = ClientInput {
                device_id: "viewer".into(),
                input_seq: seq,
                target_node_id: "home".into(),
                target_panel_id: panel.into(),
                created_at_ms: 100,
                ttl_ms: 500,
                payload: Some(ClientInputPayload::DeviceAction(action)),
                ..Default::default()
            };
            StagedInput::new(input, None)
        };
        {
            // Persist the envelopes that an older subscriber staged before the relay was retired.
            let mut cache = open();
            let staged = [row(1, RETIRED), row(2, RETIRED), row(3, "vnc"), row(4, DIRECT)];
            cache.persist_inputs(&staged, 100).expect("old outbox");
            cache
                .apply_input_ack(&InputAck {
                    device_id: "viewer".into(),
                    acked_input_seq: 1,
                })
                .expect("hub ack");
        }
        let mut cache = open();
        let (next, records) = cache.outbox_view().expect("records");
        assert_eq!(next, 5);
        assert!(records[0].acked && records[0].outcome.is_none());
        for record in [&records[1], &records[3]] {
            assert_eq!(record.outcome, Some(InputOutcome::Refused));
            assert!(!record.acked);
        }
        let cleared: i64 = cache
            .0
            .query_row(
                "SELECT count(*) FROM input_outbox WHERE input_seq IN (2,4) AND input_proto IS NULL",
                [],
                |r| r.get(0),
            )
            .expect("removed bytes");
        assert_eq!(cleared, 2);
        cache.persist_inputs(&[row(next, "vnc")], 101).expect("next input");
        drop(cache);
        let mut cache = open();
        let replay = cache.collect_unacked_replay(102, &[]).expect("ordinary replay");
        assert_eq!(replay.iter().map(|i| i.input_seq).collect::<Vec<_>>(), [3, 5]);
        assert_eq!(cache.outbox_view().expect("reopen").0, 6);
    }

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

    fn assert_cache_dbs_equal(path_oracle: &Path, path_fast: &Path, ret: RetentionPolicy, label: &str) {
        let key = ("home-a".to_string(), "p-1".to_string());
        let mut ro_oracle = SyncSubscriberCache::open(path_oracle, "dev-away", ret).expect("reopen oracle");
        let mut ro_fast = SyncSubscriberCache::open(path_fast, "dev-away", ret).expect("reopen fast");
        let (_, _, map_a, _) = ro_oracle.load_snapshot().expect("load oracle");
        let (_, _, map_b, _) = ro_fast.load_snapshot().expect("load fast");
        let a = map_a.get(&key).expect("oracle panel");
        let b = map_b.get(&key).expect("fast panel");
        assert_eq!(a.epoch(), b.epoch(), "{label}: epoch");
        assert_eq!(a.base_line_no(), b.base_line_no(), "{label}: base");
        assert_eq!(a.tail_line_no(), b.tail_line_no(), "{label}: tail");
        assert_eq!(a.known_screen_rev(), b.known_screen_rev(), "{label}: screen_rev");
        assert_eq!(a.scrollback(), b.scrollback(), "{label}: scrollback");
        assert_eq!(
            a.screen().map(|s| (&s.lines, s.rows, s.cols)),
            b.screen().map(|s| (&s.lines, s.rows, s.cols)),
            "{label}: screen"
        );
    }

    fn apply_cache_oracle_step(
        oracle: &mut SyncSubscriberCache,
        fast: &mut SyncSubscriberCache,
        state: &mut PanelMirrorState,
        has_handles: bool,
        mutate: impl FnOnce(&mut PanelMirrorState),
    ) {
        use crate::terminal::MirrorStateStamp;

        let key = ("home-a".to_string(), "p-1".to_string());
        let prev_persisted = fast.persisted_panel_stamp(&key);
        let before = MirrorStateStamp::from_state(state);
        mutate(state);
        let after = MirrorStateStamp::from_state(state);
        let upd = MirrorUpdate::from_transition(before, after, state, has_handles);
        let write = build_cache_panel_write(prev_persisted, &upd, state);
        oracle
            .persist_panel_delta(("home-a", "p-1"), state)
            .expect("oracle persist");
        assert!(
            fast.persist_panel_write(("home-a", "p-1"), &upd, &write)
                .expect("fast persist")
        );
    }

    fn cache_test_batch(epoch: u64, base: u64, start: u64, lines: Vec<String>) -> LineLogBatch {
        LineLogBatch {
            node_id: "home-a".into(),
            panel_id: "p-1".into(),
            epoch,
            base_line_no: base,
            start_line_no: start,
            lines,
        }
    }

    fn cache_test_screen(
        epoch: u64,
        srev: u64,
        base: u64,
        tail: u64,
        dims: (u32, u32),
        line: &str,
    ) -> horizon_sync_protocol::ScreenSnapshot {
        horizon_sync_protocol::ScreenSnapshot {
            node_id: "home-a".into(),
            panel_id: "p-1".into(),
            epoch,
            screen_rev: srev,
            base_line_no: base,
            tail_line_no: tail,
            rows: dims.0,
            cols: dims.1,
            lines: vec![line.into()],
            ..Default::default()
        }
    }

    fn assert_cache_drift_falls_back_and_heals(
        oracle: &mut SyncSubscriberCache,
        fast: &mut SyncSubscriberCache,
        state: &mut PanelMirrorState,
        path_oracle: &Path,
        path_fast: &Path,
        ret: RetentionPolicy,
    ) {
        use crate::terminal::MirrorStateStamp;

        fast.0
            .execute(
                "UPDATE cached_panels SET tail_line_no=99 WHERE node_id='home-a' AND panel_id='p-1'",
                [],
            )
            .expect("inject drift");
        let prev_persisted = fast.persisted_panel_stamp(&("home-a".into(), "p-1".into()));
        let before = MirrorStateStamp::from_state(state);
        let _ = state.apply_line_log_batch(&cache_test_batch(2, 0, 0, vec!["ep2-0".into()]));
        let after = MirrorStateStamp::from_state(state);
        let upd = MirrorUpdate::from_transition(before, after, state, true);
        let write = build_cache_panel_write(prev_persisted, &upd, state);
        assert!(
            !fast
                .persist_panel_write(("home-a", "p-1"), &upd, &write)
                .expect("drift detected")
        );
        oracle.persist_panel_delta(("home-a", "p-1"), state).expect("oracle");
        fast.persist_panel_delta(("home-a", "p-1"), state).expect("fast heal");
        assert_cache_dbs_equal(path_oracle, path_fast, ret, "after-drift-heal");
    }

    #[test]
    fn persist_panel_write_matches_persist_panel_delta_across_transitions() {
        use horizon_sync_protocol::ScrollbackPageResponse;

        let dir = tempdir().expect("tempdir");
        let ret = RetentionPolicy::new(12, 64 * 1024);
        let (path_oracle, path_fast) = (dir.path().join("oracle.sqlite"), dir.path().join("fast.sqlite"));
        let mut oracle = SyncSubscriberCache::open(&path_oracle, "dev-away", ret).expect("open oracle");
        let mut fast = SyncSubscriberCache::open(&path_fast, "dev-away", ret).expect("open fast");
        let mut state = PanelMirrorState::with_retention("home-a", "p-1", ret);

        let mut run = |label: &str, has_handles: bool, f: Box<dyn FnOnce(&mut PanelMirrorState)>| {
            apply_cache_oracle_step(&mut oracle, &mut fast, &mut state, has_handles, f);
            assert_cache_dbs_equal(&path_oracle, &path_fast, ret, label);
        };

        run(
            "initial-batch",
            false,
            Box::new(|st| {
                let lines = (4..10).map(|i| format!("line-{i:02}")).collect();
                let _ = st.apply_line_log_batch(&cache_test_batch(1, 4, 4, lines));
            }),
        );
        run(
            "initial-screen",
            true,
            Box::new(|st| {
                let _ = st.apply_screen_snapshot(&cache_test_screen(1, 1, 4, 10, (4, 30), "scr-1"));
            }),
        );
        run(
            "steady-append",
            false,
            Box::new(|st| {
                let _ = st.apply_line_log_batch(&cache_test_batch(1, 4, 10, vec!["line-10".into(), "line-11".into()]));
            }),
        );
        run(
            "duplicate-noop",
            true,
            Box::new(|st| {
                let _ = st.apply_line_log_batch(&cache_test_batch(1, 4, 10, vec!["line-10".into(), "line-11".into()]));
            }),
        );
        run(
            "page-prepend",
            true,
            Box::new(|st| {
                let _ = st.prepend_scrollback_page(&ScrollbackPageResponse {
                    node_id: "home-a".into(),
                    panel_id: "p-1".into(),
                    epoch: 1,
                    base_line_no: 0,
                    start_line_no: 2,
                    lines: vec!["line-02".into(), "line-03".into()],
                    has_more_older: true,
                    request_id: 1,
                });
            }),
        );
        run(
            "evict-append",
            true,
            Box::new(|st| {
                let lines = (12..18).map(|i| format!("line-{i:02}")).collect();
                let _ = st.apply_line_log_batch(&cache_test_batch(1, 2, 12, lines));
            }),
        );
        run(
            "screen-floor-advance",
            true,
            Box::new(|st| {
                let _ = st.apply_screen_snapshot(&cache_test_screen(1, 2, 8, 18, (6, 40), "scr-2-resized"));
            }),
        );
        run(
            "epoch-reset",
            true,
            Box::new(|st| {
                let _ = st.apply_screen_snapshot(&cache_test_screen(2, 1, 0, 0, (6, 40), "fresh-epoch"));
            }),
        );

        assert_cache_drift_falls_back_and_heals(&mut oracle, &mut fast, &mut state, &path_oracle, &path_fast, ret);
    }
}
