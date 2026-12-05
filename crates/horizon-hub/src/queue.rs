use std::collections::HashMap;

use horizon_sync_protocol::{
    ClientInput, DeviceRole, InputOutcome, InputStatus, LineLogBatch, MAX_BATCH_ANSI_BYTES, MAX_BATCH_LINES,
    MAX_PENDING_INPUTS_PER_DEVICE, MAX_SCROLLBACK_PAGE_LIMIT, PanelSyncCursor, ProtocolValidationError,
    RetentionPolicy, ScreenSnapshot, ScrollbackPageRequest, ScrollbackPageResponse, authorize_input_for_role,
    effective_client_input_ttl_ms, sanitize_ansi_sgr_line,
};
use prost::Message as _;
use rusqlite::{Connection, OptionalExtension as _, params};

use crate::store::{HubStore, decode_blobs, from_i64, query_vec, sql_i64, verr};
use crate::{MAX_HUB_INPUT_TTL_MS, Result};

const DELIVERED_HISTORY_WINDOW: u64 = 256;
const SQL_WATERMARKS: &str = "SELECT p.panel_id, COALESCE(l.epoch, COALESCE(s.epoch, 0)), COALESCE(l.tail_line_no, 0), COALESCE(s.screen_rev, 0) FROM panels p LEFT JOIN panel_logs l ON l.node_id = p.node_id AND l.panel_id = p.panel_id LEFT JOIN panel_screens s ON s.node_id = p.node_id AND s.panel_id = p.panel_id WHERE p.node_id = ?1";
const SQL_LINES_ASC: &str = "SELECT text FROM scrollback_lines WHERE node_id = ?1 AND panel_id = ?2 AND epoch = ?3 AND line_no >= ?4 ORDER BY line_no ASC LIMIT ?5";
const SQL_LINES_DESC: &str = "SELECT text FROM scrollback_lines WHERE node_id = ?1 AND panel_id = ?2 AND epoch = ?3 AND line_no >= ?4 AND line_no < ?5 ORDER BY line_no DESC LIMIT ?6";
const SQL_INS_INPUT: &str = "INSERT INTO input_queue (device_id, input_seq, target_node_id, target_panel_id, created_at_ms, expires_at_ms, proto, outcome, detail, status_delivered) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, '', 0)";
const SQL_PENDING_NODE: &str = "SELECT proto FROM input_queue WHERE target_node_id = ?1 AND outcome = 0 AND expires_at_ms >= ?2 ORDER BY device_id ASC, input_seq ASC";
const SQL_RETAINED_STATUSES: &str = "SELECT input_seq, outcome, detail FROM input_queue WHERE device_id = ?1 AND input_seq > ?2 AND outcome != 0 ORDER BY input_seq LIMIT ?3";

fn status_msg(device_id: String, input_seq: u64, outcome: i32, detail: String) -> InputStatus {
    InputStatus {
        device_id,
        input_seq,
        outcome,
        detail,
    }
}

impl HubStore {
    pub(crate) fn flush_staged_terminal_state(
        &mut self,
        batches: &[LineLogBatch],
        screens: &HashMap<(String, String), ScreenSnapshot>,
        ret: RetentionPolicy,
    ) -> Result<Vec<PanelSyncCursor>> {
        if batches.is_empty() && screens.is_empty() {
            return Ok(Vec::new());
        }
        let tx = self.imm_tx()?;
        let mut acks: HashMap<(String, String), PanelSyncCursor> = HashMap::new();
        for batch in batches {
            if let Some(cur) = apply_batch_tx(&tx, batch, ret)? {
                acks.insert((cur.node_id.clone(), cur.panel_id.clone()), cur);
            }
        }
        for ((node_id, panel_id), snap) in screens {
            apply_screen_tx(&tx, node_id, panel_id, snap)?;
            if let Some(cur) = acks.get_mut(&(node_id.clone(), panel_id.clone()))
                && snap.epoch == cur.epoch
            {
                cur.known_screen_rev = cur.known_screen_rev.max(snap.screen_rev);
            }
        }
        tx.commit()?;
        Ok(acks.into_values().collect())
    }

    pub(crate) fn panel_watermarks_for_node(&self, node_id: &str) -> Result<Vec<PanelSyncCursor>> {
        query_vec(&self.conn, SQL_WATERMARKS, params![node_id], |r| {
            let (ep, ack, rev) = (from_i64(r.get(1)?), from_i64(r.get(2)?), from_i64(r.get(3)?));
            Ok(PanelSyncCursor {
                node_id: node_id.into(),
                panel_id: r.get(0)?,
                epoch: ep,
                acked_line_no: ack,
                known_screen_rev: rev,
                max_catchup_lines: 0,
            })
        })
    }

    fn latest_screen_after(
        &self,
        node_id: &str,
        panel_id: &str,
        min_rev: (u64, u64),
    ) -> Result<Option<ScreenSnapshot>> {
        let sql = "SELECT epoch, screen_rev, proto FROM panel_screens WHERE node_id = ?1 AND panel_id = ?2";
        let Some((ep, rev, bytes)) = self
            .conn
            .query_row(sql, params![node_id, panel_id], |r| {
                Ok((from_i64(r.get(0)?), from_i64(r.get(1)?), r.get::<_, Vec<u8>>(2)?))
            })
            .optional()?
        else {
            return Ok(None);
        };
        if (ep, rev) <= min_rev {
            return Ok(None);
        }
        let Ok(mut snap) = ScreenSnapshot::decode(bytes.as_slice()) else {
            return Ok(None);
        };
        if let Some((lep, base, tail)) = read_log_meta(&self.conn, node_id, panel_id)?
            && lep == snap.epoch
        {
            (snap.base_line_no, snap.tail_line_no) = (snap.base_line_no.max(base), snap.tail_line_no.max(tail));
        }
        Ok(Some(snap))
    }

    pub(crate) fn catch_up_from_store(
        &self,
        cur: &PanelSyncCursor,
        max_chunk: usize,
        include_screen: bool,
    ) -> Result<(Vec<LineLogBatch>, Option<ScreenSnapshot>, PanelSyncCursor)> {
        let (mut next, mut batches) = (cur.clone(), Vec::new());
        if let Some((ep, base, tail)) = read_log_meta(&self.conn, &cur.node_id, &cur.panel_id)?
            && ep >= cur.epoch
        {
            let capped = (cur.epoch != ep || cur.acked_line_no == 0) && cur.max_catchup_lines > 0;
            let start = if capped {
                tail.saturating_sub(u64::from(cur.max_catchup_lines)).max(base)
            } else if cur.epoch == ep {
                cur.acked_line_no.max(base).min(tail)
            } else {
                base
            };
            let eff_base = if capped { start } else { base };
            let lines = if start < tail {
                let cap_i = sql_i64(max_chunk.clamp(1, MAX_BATCH_LINES) as u64)?;
                let raw = query_vec(
                    &self.conn,
                    SQL_LINES_ASC,
                    params![cur.node_id, cur.panel_id, sql_i64(ep)?, sql_i64(start)?, cap_i],
                    |r| r.get(0),
                )?;
                cap_batch_bytes(raw)
            } else {
                Vec::new()
            };
            let new_ack = start.saturating_add(lines.len() as u64);
            if !lines.is_empty() || cur.epoch != ep {
                batches.push(LineLogBatch {
                    node_id: cur.node_id.clone(),
                    panel_id: cur.panel_id.clone(),
                    epoch: ep,
                    base_line_no: eff_base,
                    start_line_no: start,
                    lines,
                });
            }
            if ep > next.epoch {
                next.known_screen_rev = 0;
            }
            (next.epoch, next.acked_line_no, next.max_catchup_lines) = (ep, new_ack, 0);
        }
        let screen = if include_screen {
            self.latest_screen_after(&cur.node_id, &cur.panel_id, (next.epoch, next.known_screen_rev))?
        } else {
            None
        };
        if let Some(s) = &screen {
            if s.epoch > next.epoch {
                (next.epoch, next.acked_line_no) = (s.epoch, 0);
            }
            next.known_screen_rev = s.screen_rev;
        }
        Ok((batches, screen, next))
    }

    /// # Errors
    /// Returns [`HubError`] on SQLite or range failure.
    pub fn page_scrollback(&self, req: &ScrollbackPageRequest) -> Result<Option<ScrollbackPageResponse>> {
        let _ = sql_i64(req.epoch)?;
        let Some((ep, base, tail)) = read_log_meta(&self.conn, &req.node_id, &req.panel_id)? else {
            return Ok(None);
        };
        if req.epoch != ep {
            return Ok(None);
        }
        let end = req.end_line_no_exclusive.min(tail).max(base);
        let lim_i = sql_i64(u64::from(req.limit.clamp(1, MAX_SCROLLBACK_PAGE_LIMIT)))?;
        let raw = query_vec(
            &self.conn,
            SQL_LINES_DESC,
            params![
                req.node_id,
                req.panel_id,
                sql_i64(ep)?,
                sql_i64(base)?,
                sql_i64(end)?,
                lim_i
            ],
            |r| r.get(0),
        )?;
        let mut lines = cap_batch_bytes(raw);
        lines.reverse();
        let start = end.saturating_sub(lines.len() as u64);
        Ok(Some(ScrollbackPageResponse {
            node_id: req.node_id.clone(),
            panel_id: req.panel_id.clone(),
            epoch: ep,
            base_line_no: base,
            start_line_no: start,
            lines,
            has_more_older: start > base,
            request_id: req.request_id,
        }))
    }

    pub(crate) fn acked_input_seq(&self, device_id: &str) -> Result<u64> {
        max_input_seq(&self.conn, device_id)
    }

    pub(crate) fn enqueue_client_input(
        &mut self,
        role: DeviceRole,
        inp: &ClientInput,
        now_ms: u64,
    ) -> Result<(u64, Option<InputStatus>)> {
        let seq_i = sql_i64(inp.input_seq)?;
        let tx = self.imm_tx()?;
        let cur_max = max_input_seq(&tx, &inp.device_id)?;
        let dup_sql = "SELECT outcome, detail FROM input_queue WHERE device_id = ?1 AND input_seq = ?2";
        if let Some((out, det)) = tx
            .query_row(dup_sql, params![inp.device_id, seq_i], |r| {
                Ok((r.get::<_, i32>(0)?, r.get::<_, String>(1)?))
            })
            .optional()?
        {
            tx.commit()?;
            return Ok((
                cur_max,
                (out != 0).then(|| status_msg(inp.device_id.clone(), inp.input_seq, out, det)),
            ));
        }
        if inp.input_seq <= cur_max.saturating_sub(DELIVERED_HISTORY_WINDOW) {
            tx.commit()?;
            return Ok((cur_max, None));
        }
        let cnt = usize::try_from(tx.query_row(
            "SELECT COUNT(*) FROM input_queue WHERE device_id = ?1 AND outcome = 0",
            params![inp.device_id],
            |r| r.get::<_, i64>(0),
        )?)
        .unwrap_or(0);
        if cnt >= MAX_PENDING_INPUTS_PER_DEVICE {
            return Err(verr(ProtocolValidationError::CountExceeded(
                "pending_inputs",
                cnt.saturating_add(1),
                MAX_PENDING_INPUTS_PER_DEVICE,
            )));
        }
        let ttl_ms = effective_client_input_ttl_ms(inp).min(MAX_HUB_INPUT_TTL_MS);
        let created = if inp.created_at_ms == 0 {
            now_ms
        } else {
            inp.created_at_ms.min(now_ms)
        };
        let expires = created.saturating_add(u64::from(ttl_ms));
        let mut norm = inp.clone();
        (norm.ttl_ms, norm.created_at_ms) = (ttl_ms, created);
        let out = if authorize_input_for_role(role, &norm).is_err() {
            InputOutcome::RoleDenied as i32
        } else if now_ms > expires {
            InputOutcome::Expired as i32
        } else {
            0
        };
        tx.execute(
            SQL_INS_INPUT,
            params![
                norm.device_id,
                seq_i,
                norm.target_node_id,
                norm.target_panel_id,
                sql_i64(created)?,
                sql_i64(expires)?,
                norm.encode_to_vec(),
                out
            ],
        )?;
        let max_ack = cur_max.max(norm.input_seq);
        let prune_i = sql_i64(max_ack.saturating_sub(DELIVERED_HISTORY_WINDOW))?;
        tx.execute(
            "DELETE FROM input_queue WHERE device_id = ?1 AND outcome != 0 AND status_delivered = 1 AND input_seq < ?2",
            params![norm.device_id, prune_i],
        )?;
        tx.commit()?;
        Ok((
            max_ack,
            (out != 0).then(|| status_msg(norm.device_id, norm.input_seq, out, String::new())),
        ))
    }

    pub(crate) fn pending_inputs_for_node(&self, node_id: &str, now_ms: u64) -> Result<Vec<ClientInput>> {
        decode_blobs(&self.conn, SQL_PENDING_NODE, params![node_id, sql_i64(now_ms)?])
    }

    pub(crate) fn record_input_status(&mut self, node_id: &str, st: &InputStatus) -> Result<Option<InputStatus>> {
        if st.outcome == 0 {
            return Ok(None);
        }
        let seq_i = sql_i64(st.input_seq)?;
        let tx = self.imm_tx()?;
        let sql = "UPDATE input_queue SET outcome = ?1, detail = ?2, status_delivered = 0 WHERE device_id = ?3 AND input_seq = ?4 AND target_node_id = ?5 AND outcome = 0";
        let n = tx.execute(sql, params![st.outcome, st.detail, st.device_id, seq_i, node_id])?;
        tx.commit()?;
        Ok((n > 0).then(|| st.clone()))
    }

    pub(crate) fn sweep_expired_inputs(&mut self, now_ms: u64) -> Result<Vec<InputStatus>> {
        let now_i = sql_i64(now_ms)?;
        let tx = self.imm_tx()?;
        let sql = "SELECT device_id, input_seq FROM input_queue WHERE outcome = 0 AND expires_at_ms < ?1 ORDER BY device_id ASC, input_seq ASC";
        let expired = query_vec(&tx, sql, params![now_i], |r| {
            Ok((r.get::<_, String>(0)?, from_i64(r.get(1)?)))
        })?;
        if !expired.is_empty() {
            tx.execute(
                "UPDATE input_queue SET outcome = ?1, status_delivered = 0 WHERE outcome = 0 AND expires_at_ms < ?2",
                params![InputOutcome::Expired as i32, now_i],
            )?;
        }
        tx.commit()?;
        Ok(expired
            .into_iter()
            .map(|(d, s)| status_msg(d, s, InputOutcome::Expired as i32, String::new()))
            .collect())
    }

    pub(crate) fn retained_statuses(&self, dev_id: &str, after: u64, limit: usize) -> Result<Vec<InputStatus>> {
        query_vec(
            &self.conn,
            SQL_RETAINED_STATUSES,
            params![dev_id, sql_i64(after)?, sql_i64(limit as u64)?],
            |r| Ok(status_msg(dev_id.into(), from_i64(r.get(0)?), r.get(1)?, r.get(2)?)),
        )
    }

    pub(crate) fn input_status_pruned(&self, device_id: &str, seq: u64) -> Result<bool> {
        let sql = "SELECT ?2 < COALESCE(MAX(input_seq), 0) - ?3
            AND NOT EXISTS (SELECT 1 FROM input_queue WHERE device_id = ?1 AND input_seq = ?2)
            FROM input_queue WHERE device_id = ?1";
        Ok(self.conn.query_row(
            sql,
            params![device_id, sql_i64(seq)?, sql_i64(DELIVERED_HISTORY_WINDOW)?],
            |r| r.get(0),
        )?)
    }

    pub(crate) fn confirm_input_statuses(&mut self, device_id: &str, sequences: &[u64]) -> Result {
        let tx = self.imm_tx()?;
        {
            let mut update = tx.prepare_cached(
                "UPDATE input_queue SET status_delivered = 1 WHERE device_id = ?1 AND input_seq = ?2 AND outcome != 0 AND status_delivered = 0",
            )?;
            for seq in sequences {
                update.execute(params![device_id, sql_i64(*seq)?])?;
            }
        }
        Ok(tx.commit()?)
    }
}

fn max_input_seq(conn: &Connection, id: &str) -> Result<u64> {
    conn.query_row(
        "SELECT COALESCE(MAX(input_seq), 0) FROM input_queue WHERE device_id = ?1",
        params![id],
        |r| Ok(from_i64(r.get(0)?)),
    )
    .map_err(Into::into)
}

fn cap_batch_bytes(raw: Vec<String>) -> Vec<String> {
    let (mut out, mut bytes) = (Vec::with_capacity(raw.len()), 0usize);
    for line in raw {
        if !out.is_empty() && bytes.saturating_add(line.len()) > MAX_BATCH_ANSI_BYTES {
            break;
        }
        bytes = bytes.saturating_add(line.len());
        out.push(line);
    }
    out
}

fn panel_exists(conn: &Connection, node_id: &str, panel_id: &str) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM panels WHERE node_id = ?1 AND panel_id = ?2",
            params![node_id, panel_id],
            |r| r.get::<_, i32>(0),
        )
        .optional()?
        .is_some())
}

fn read_log_meta(conn: &Connection, node_id: &str, panel_id: &str) -> Result<Option<(u64, u64, u64)>> {
    let sql = "SELECT epoch, base_line_no, tail_line_no FROM panel_logs WHERE node_id = ?1 AND panel_id = ?2";
    conn.query_row(sql, params![node_id, panel_id], |r| {
        Ok((from_i64(r.get(0)?), from_i64(r.get(1)?), from_i64(r.get(2)?)))
    })
    .optional()
    .map_err(Into::into)
}

fn sum_panel_bytes(tx: &Connection, node_id: &str, panel_id: &str, ep_i: i64) -> Result<usize> {
    let sql =
        "SELECT COALESCE(SUM(byte_len), 0) FROM scrollback_lines WHERE node_id = ?1 AND panel_id = ?2 AND epoch = ?3";
    Ok(usize::try_from(tx.query_row(sql, params![node_id, panel_id, ep_i], |r| r.get::<_, i64>(0))?).unwrap_or(0))
}

fn apply_batch_tx(tx: &Connection, b: &LineLogBatch, ret: RetentionPolicy) -> Result<Option<PanelSyncCursor>> {
    if !panel_exists(tx, &b.node_id, &b.panel_id)? {
        return Ok(None);
    }
    let Some(batch_end) = b.start_line_no.checked_add(b.lines.len() as u64) else {
        return Ok(None);
    };
    let (_, _, _) = (sql_i64(b.epoch)?, sql_i64(b.base_line_no)?, sql_i64(batch_end)?);
    let (mut ep, mut base, mut tail) = read_log_meta(tx, &b.node_id, &b.panel_id)?.unwrap_or((0, 0, 0));
    if b.epoch < ep {
        return Ok(None);
    }
    if b.epoch > ep {
        tx.execute(
            "DELETE FROM scrollback_lines WHERE node_id = ?1 AND panel_id = ?2 AND epoch < ?3",
            params![b.node_id, b.panel_id, sql_i64(b.epoch)?],
        )?;
        (ep, base, tail) = (b.epoch, b.base_line_no, b.base_line_no);
    }
    let ep_i = sql_i64(ep)?;
    if b.base_line_no > base {
        tx.execute(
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
            tx.execute(
                ins_sql,
                params![b.node_id, b.panel_id, ep_i, tail_i, clean, sql_i64(clean.len() as u64)?],
            )?;
            tail = next_tail;
        }
        let line_floor = tail.saturating_sub(ret.max_lines as u64).max(base);
        if line_floor > base {
            tx.execute(
                "DELETE FROM scrollback_lines WHERE node_id = ?1 AND panel_id = ?2 AND epoch = ?3 AND line_no < ?4",
                params![b.node_id, b.panel_id, ep_i, sql_i64(line_floor)?],
            )?;
            base = line_floor;
        }
        while tail.saturating_sub(base) > 1 && sum_panel_bytes(tx, &b.node_id, &b.panel_id, ep_i)? > ret.max_bytes {
            tx.execute(
                "DELETE FROM scrollback_lines WHERE node_id = ?1 AND panel_id = ?2 AND epoch = ?3 AND line_no = ?4",
                params![b.node_id, b.panel_id, ep_i, sql_i64(base)?],
            )?;
            base = base.saturating_add(1);
        }
    }
    let total_bytes = sum_panel_bytes(tx, &b.node_id, &b.panel_id, ep_i)?;
    let log_sql = "INSERT OR REPLACE INTO panel_logs (node_id, panel_id, epoch, base_line_no, tail_line_no, total_bytes) VALUES (?1, ?2, ?3, ?4, ?5, ?6)";
    tx.execute(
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

fn apply_screen_tx(tx: &Connection, node_id: &str, panel_id: &str, snap: &ScreenSnapshot) -> Result {
    if !panel_exists(tx, node_id, panel_id)? {
        return Ok(());
    }
    let (ep_i, rev_i) = (sql_i64(snap.epoch)?, sql_i64(snap.screen_rev)?);
    let sql = "SELECT epoch, screen_rev FROM panel_screens WHERE node_id = ?1 AND panel_id = ?2";
    if tx
        .query_row(sql, params![node_id, panel_id], |r| {
            Ok((from_i64(r.get(0)?), from_i64(r.get(1)?)))
        })
        .optional()?
        .is_some_and(|cur| (snap.epoch, snap.screen_rev) <= cur)
    {
        return Ok(());
    }
    let up = "INSERT OR REPLACE INTO panel_screens (node_id, panel_id, epoch, screen_rev, proto) VALUES (?1, ?2, ?3, ?4, ?5)";
    tx.execute(up, params![node_id, panel_id, ep_i, rev_i, snap.encode_to_vec()])?;
    Ok(())
}
