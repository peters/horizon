use std::collections::{HashMap, HashSet};
use std::net::IpAddr;

use horizon_sync_protocol::{
    DeviceRole, MAX_PAIRING_CODE_FAILED_ATTEMPTS, ProtocolValidationError, encode_short_pairing_code,
    normalize_pairing_code, validate_sync_id, validate_token_format,
};
use rusqlite::{Connection, OptionalExtension as _, params};
use sha2::{Digest as _, Sha256};
use tungstenite::handshake::server::{Callback, ErrorResponse, Request, Response};
use tungstenite::http::{HeaderValue, StatusCode};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::server::{HubState, SharedHub};
use crate::store::{HubStore, clean_or_default, count_rows, from_i64, query_vec, sql_i64, verr};
use crate::{
    AUTH_RATE_WINDOW_MS, DEFAULT_PAIRING_TTL_MS, DEVICE_ID_HEADER, DEVICE_NAME_HEADER, DEVICE_TOKEN_HEADER, DeviceInfo,
    HubError, IssuedDevice, IssuedPairingCode, MAX_ACTIVE_PAIRING_CODES, MAX_AUTH_FAILURES_PER_WINDOW,
    MAX_PAIRING_TTL_MS, MAX_REGISTERED_DEVICES, NODE_ID_HEADER, PAIRING_CODE_HEADER, Result, unix_now_ms,
};

const MAX_TRACKED_AUTH_IPS: usize = 256;
const SQL_DEVICES: &str = "SELECT device_id, display_name, role, token_sha256, node_id, created_at_ms, revoked_at_ms FROM devices ORDER BY created_at_ms ASC, device_id ASC";
const SQL_ACTIVE_CODES: &str = "SELECT code_id, code_sha256, role, node_id FROM pairing_codes WHERE redeemed_at_ms IS NULL AND expires_at_ms > ?1 AND failed_attempts < ?2";

pub(crate) fn sha256_digest(raw: &str) -> [u8; 32] {
    Sha256::digest(raw.as_bytes()).into()
}

pub(crate) fn digest_matches(expected: &[u8], candidate: &[u8; 32]) -> bool {
    expected.len() == 32 && expected.iter().zip(candidate).fold(0u8, |acc, (&a, &b)| acc | (a ^ b)) == 0
}

fn generate_secret_token() -> Zeroizing<String> {
    Zeroizing::new(format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple()))
}

#[cfg(unix)]
fn generate_pairing_entropy() -> Result<Zeroizing<[u8; 5]>> {
    use std::io::Read as _;
    let mut buf = Zeroizing::new([0u8; 5]);
    std::fs::File::open("/dev/urandom")?.read_exact(buf.as_mut())?;
    Ok(buf)
}

#[cfg(not(unix))]
fn generate_pairing_entropy() -> Result<Zeroizing<[u8; 5]>> {
    let mut buf = Zeroizing::new([0u8; 5]);
    buf.copy_from_slice(&Uuid::new_v4().as_bytes()[..5]);
    Ok(buf)
}

fn extract_bearer_token(header_value: &str) -> Option<&str> {
    let (scheme, rest) = header_value.trim().split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then_some(rest.trim())
        .filter(|t| !t.is_empty())
}

#[derive(Clone, Copy, Debug, Default)]
struct FailureWindow {
    window_start_ms: u64,
    failures: usize,
}

#[derive(Debug, Default)]
pub(crate) struct AuthRateLimiter {
    by_source: HashMap<Option<IpAddr>, FailureWindow>,
}

impl AuthRateLimiter {
    pub(crate) fn record_failure_is_limited(&mut self, source: Option<IpAddr>, now_ms: u64) -> bool {
        if !self.by_source.contains_key(&source) && self.by_source.len() >= MAX_TRACKED_AUTH_IPS {
            self.by_source
                .retain(|_, w| now_ms.saturating_sub(w.window_start_ms) < AUTH_RATE_WINDOW_MS);
            if self.by_source.len() >= MAX_TRACKED_AUTH_IPS
                && let Some(oldest) = self
                    .by_source
                    .iter()
                    .min_by_key(|(_, w)| w.window_start_ms)
                    .map(|(&k, _)| k)
            {
                self.by_source.remove(&oldest);
            }
        }
        let win = self.by_source.entry(source).or_default();
        if now_ms.saturating_sub(win.window_start_ms) >= AUTH_RATE_WINDOW_MS {
            *win = FailureWindow {
                window_start_ms: now_ms,
                failures: 0,
            };
        }
        win.failures = win.failures.saturating_add(1);
        win.failures > MAX_AUTH_FAILURES_PER_WINDOW
    }
}

impl HubStore {
    /// # Errors
    /// Returns [`HubError`] if validation fails, device ID is duplicate, cap is exceeded, or SQLite fails.
    pub fn issue_device(
        &mut self,
        id: &str,
        name: &str,
        role: DeviceRole,
        node_id: &str,
        now_ms: u64,
    ) -> Result<IssuedDevice> {
        validate_role_and_node(role, node_id)?;
        validate_sync_id(id, "device_id")?;
        let now_i = sql_i64(now_ms)?;
        let tx = self.imm_tx()?;
        let issued = insert_new_device_tx(&tx, id, name, role, node_id, now_ms, now_i)?;
        tx.commit()?;
        Ok(issued)
    }

    /// # Errors
    /// Returns [`HubError::Auth`] if the token format is invalid, unknown, or revoked.
    pub fn authenticate_bearer(&self, token: &str) -> Result<DeviceInfo> {
        validate_token_format(token).map_err(|_| HubError::Auth("invalid bearer token format"))?;
        let candidate = sha256_digest(token);
        let mut matched = None;
        for (info, hash) in load_devices(&self.conn)? {
            if info.revoked_at_ms.is_none() && info.role != DeviceRole::Unspecified && digest_matches(&hash, &candidate)
            {
                matched = Some(info);
            }
        }
        matched.ok_or(HubError::Auth("invalid or revoked bearer token"))
    }

    pub(crate) fn is_device_active(&self, id: &str) -> Result<bool> {
        let sql = "SELECT 1 FROM devices WHERE device_id = ?1 AND revoked_at_ms IS NULL";
        Ok(self
            .conn
            .query_row(sql, params![id], |r| r.get::<_, i32>(0))
            .optional()?
            .is_some())
    }

    /// # Errors
    /// Returns [`HubError`] if role/node validation fails or active pairing code cap is exceeded.
    pub fn create_pairing_code(
        &mut self,
        role: DeviceRole,
        node_id: &str,
        ttl_ms: u64,
        now_ms: u64,
    ) -> Result<IssuedPairingCode> {
        validate_role_and_node(role, node_id)?;
        let eff_ttl = if ttl_ms == 0 {
            DEFAULT_PAIRING_TTL_MS
        } else {
            ttl_ms.min(MAX_PAIRING_TTL_MS)
        };
        let expires_at_ms = now_ms.saturating_add(eff_ttl);
        let (now_i, exp_i) = (sql_i64(now_ms)?, sql_i64(expires_at_ms)?);
        let tx = self.imm_tx()?;
        tx.execute(
            "DELETE FROM pairing_codes WHERE redeemed_at_ms IS NULL AND expires_at_ms <= ?1",
            params![now_i],
        )?;
        if count_rows(&tx, "SELECT COUNT(*) FROM pairing_codes WHERE redeemed_at_ms IS NULL")?
            >= MAX_ACTIVE_PAIRING_CODES
        {
            return Err(HubError::Config("maximum active pairing codes reached".into()));
        }
        let code_id = format!("pair-{}", &Uuid::new_v4().simple().to_string()[..12]);
        let entropy = generate_pairing_entropy()?;
        let display_code = Zeroizing::new(encode_short_pairing_code(*entropy));
        let canonical = Zeroizing::new(normalize_pairing_code(&display_code)?);
        let sql = "INSERT INTO pairing_codes (code_id, code_sha256, role, node_id, created_at_ms, expires_at_ms, failed_attempts) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0)";
        tx.execute(
            sql,
            params![
                code_id,
                sha256_digest(&canonical).as_slice(),
                role as i32,
                node_id,
                now_i,
                exp_i
            ],
        )?;
        tx.commit()?;
        Ok(IssuedPairingCode {
            code_id,
            pairing_code: display_code,
            role,
            node_id: node_id.into(),
            expires_at_ms,
        })
    }

    /// # Errors
    /// Returns [`HubError`] if the pairing code is invalid, expired, redeemed, or `device_id` already exists.
    pub fn redeem_pairing_code(&mut self, code: &str, dev_id: &str, name: &str, now_ms: u64) -> Result<IssuedDevice> {
        self.redeem_pairing_code_with_node(code, dev_id, name, "", now_ms)
    }

    /// # Errors
    /// Returns [`HubError`] if the pairing code is invalid, expired, redeemed, `device_id` already exists,
    /// or `requested_node_id` is invalid, forbidden for the code's role, mismatches the code's bound node,
    /// or is already owned by another device or node.
    pub fn redeem_pairing_code_with_node(
        &mut self,
        code: &str,
        dev_id: &str,
        name: &str,
        requested_node_id: &str,
        now_ms: u64,
    ) -> Result<IssuedDevice> {
        match self.try_redeem_pairing_code(code, dev_id, name, requested_node_id, now_ms) {
            Ok(issued) => Ok(issued),
            Err(err) => {
                if !matches!(err, HubError::Sqlite(_)) {
                    self.record_failed_pairing_attempt(now_ms)?;
                }
                Err(err)
            }
        }
    }

    fn try_redeem_pairing_code(
        &mut self,
        code: &str,
        dev_id: &str,
        name: &str,
        requested_node_id: &str,
        now_ms: u64,
    ) -> Result<IssuedDevice> {
        let canonical =
            Zeroizing::new(normalize_pairing_code(code).map_err(|_| HubError::Auth("invalid pairing code format"))?);
        validate_sync_id(dev_id, "device_id")?;
        let req_node = requested_node_id.trim();
        if !req_node.is_empty() {
            validate_sync_id(req_node, "node_id")?;
        }
        let (now_i, max_fail) = (sql_i64(now_ms)?, i64::from(MAX_PAIRING_CODE_FAILED_ATTEMPTS));
        let candidate = sha256_digest(&canonical);
        let rows = query_vec(&self.conn, SQL_ACTIVE_CODES, params![now_i, max_fail], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, i32>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        let mut hit = None;
        for (cid, hash, role_raw, node_id) in rows {
            if digest_matches(&hash, &candidate)
                && let Ok(role) = DeviceRole::try_from(role_raw)
            {
                hit = Some((cid, role, node_id));
            }
        }
        let (code_id, role, code_node_id) = hit.ok_or(HubError::Auth("invalid, expired, or redeemed pairing code"))?;
        let effective_node_id = resolve_pairing_node_id(role, &code_node_id, req_node)?;
        let tx = self.imm_tx()?;
        check_node_id_available_tx(&tx, &effective_node_id, dev_id)?;
        let upd = "UPDATE pairing_codes SET redeemed_at_ms = ?1, redeemed_device_id = ?2 WHERE code_id = ?3 AND redeemed_at_ms IS NULL AND expires_at_ms > ?1 AND failed_attempts < ?4";
        if tx.execute(upd, params![now_i, dev_id, code_id, max_fail])? != 1 {
            return Err(HubError::Auth("pairing code already redeemed"));
        }
        let issued = insert_new_device_tx(&tx, dev_id, name, role, &effective_node_id, now_ms, now_i)?;
        tx.commit()?;
        Ok(issued)
    }

    pub(crate) fn record_failed_pairing_attempt(&mut self, now_ms: u64) -> Result {
        let (now_i, max_fail) = (sql_i64(now_ms)?, i64::from(MAX_PAIRING_CODE_FAILED_ATTEMPTS));
        let tx = self.imm_tx()?;
        tx.execute(
            "UPDATE pairing_codes SET failed_attempts = failed_attempts + 1 WHERE redeemed_at_ms IS NULL AND expires_at_ms > ?1",
            params![now_i],
        )?;
        tx.execute(
            "UPDATE pairing_codes SET expires_at_ms = ?1 WHERE redeemed_at_ms IS NULL AND expires_at_ms > ?1 AND failed_attempts >= ?2",
            params![now_i, max_fail],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// # Errors
    /// Returns [`HubError`] on SQLite failure.
    pub fn revoked_device_ids(&self) -> Result<HashSet<String>> {
        let sql = "SELECT device_id FROM devices WHERE revoked_at_ms IS NOT NULL";
        Ok(query_vec(&self.conn, sql, [], |r| r.get(0))?.into_iter().collect())
    }

    /// # Errors
    /// Returns [`HubError`] on SQLite failure.
    pub fn list_devices(&self) -> Result<Vec<DeviceInfo>> {
        Ok(load_devices(&self.conn)?.into_iter().map(|(info, _)| info).collect())
    }
}

fn load_devices(conn: &Connection) -> Result<Vec<(DeviceInfo, Vec<u8>)>> {
    query_vec(conn, SQL_DEVICES, [], |r| {
        let role = DeviceRole::try_from(r.get::<_, i32>(2)?).unwrap_or(DeviceRole::Unspecified);
        let rev = r.get::<_, Option<i64>>(6)?.map(from_i64);
        let info = DeviceInfo {
            device_id: r.get(0)?,
            display_name: r.get(1)?,
            role,
            node_id: r.get(4)?,
            created_at_ms: from_i64(r.get(5)?),
            revoked_at_ms: rev,
        };
        Ok((info, r.get(3)?))
    })
}

fn insert_new_device_tx(
    tx: &Connection,
    id: &str,
    name: &str,
    role: DeviceRole,
    node_id: &str,
    now_ms: u64,
    now_i: i64,
) -> Result<IssuedDevice> {
    if count_rows(tx, "SELECT COUNT(*) FROM devices WHERE revoked_at_ms IS NULL")? >= MAX_REGISTERED_DEVICES {
        return Err(HubError::Auth("maximum registered devices reached"));
    }
    if tx
        .query_row("SELECT 1 FROM devices WHERE device_id = ?1", params![id], |r| {
            r.get::<_, i32>(0)
        })
        .optional()?
        .is_some()
    {
        return Err(HubError::Auth("device_id already registered"));
    }
    let (clean_name, token) = (clean_or_default(name, id), generate_secret_token());
    let sql = "INSERT INTO devices (device_id, display_name, role, token_sha256, node_id, created_at_ms, revoked_at_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)";
    tx.execute(
        sql,
        params![
            id,
            clean_name,
            role as i32,
            sha256_digest(&token).as_slice(),
            node_id,
            now_i
        ],
    )?;
    let info = DeviceInfo {
        device_id: id.into(),
        display_name: clean_name,
        role,
        node_id: node_id.into(),
        created_at_ms: now_ms,
        revoked_at_ms: None,
    };
    Ok(IssuedDevice {
        info,
        bearer_token: token,
    })
}

fn resolve_pairing_node_id(role: DeviceRole, code_node_id: &str, req_node: &str) -> Result<String> {
    let effective = if code_node_id.is_empty() {
        req_node
    } else {
        if !req_node.is_empty() && req_node != code_node_id {
            return Err(HubError::Auth("requested node_id does not match pairing code"));
        }
        code_node_id
    };
    validate_role_and_node(role, effective)?;
    Ok(effective.into())
}

fn check_node_id_available_tx(tx: &Connection, node_id: &str, dev_id: &str) -> Result {
    if node_id.is_empty() {
        return Ok(());
    }
    let device_conflict = tx
        .query_row(
            "SELECT 1 FROM devices WHERE node_id = ?1 AND revoked_at_ms IS NULL AND device_id != ?2",
            params![node_id, dev_id],
            |r| r.get::<_, i32>(0),
        )
        .optional()?
        .is_some();
    if device_conflict {
        return Err(HubError::Auth("node_id already owned by another active device"));
    }
    let node_conflict = tx
        .query_row(
            "SELECT 1 FROM nodes WHERE node_id = ?1 AND owner_device_id != ?2",
            params![node_id, dev_id],
            |r| r.get::<_, i32>(0),
        )
        .optional()?
        .is_some();
    if node_conflict {
        return Err(HubError::Auth("node_id already owned by another node"));
    }
    Ok(())
}

fn validate_role_and_node(role: DeviceRole, node_id: &str) -> Result {
    if role == DeviceRole::Unspecified || (!node_id.is_empty() && role != DeviceRole::Full) {
        return Err(verr(ProtocolValidationError::RoleDenied));
    }
    (!node_id.is_empty())
        .then(|| validate_sync_id(node_id, "node_id"))
        .transpose()
        .map(|_| ())
        .map_err(Into::into)
}

fn verify_request(
    store: &mut HubStore,
    limiter: &mut AuthRateLimiter,
    peer_ip: Option<IpAddr>,
    req: &Request,
    now_ms: u64,
) -> Result<(DeviceInfo, Option<Zeroizing<String>>)> {
    let h = req.headers();
    let res = if h.contains_key("Authorization") && h.contains_key(PAIRING_CODE_HEADER) {
        store.record_failed_pairing_attempt(now_ms)?;
        Err(HubError::Auth("ambiguous authentication headers"))
    } else if let Some(auth_hdr) = h.get("Authorization") {
        auth_hdr
            .to_str()
            .ok()
            .and_then(extract_bearer_token)
            .ok_or(HubError::Auth("malformed Authorization header"))
            .and_then(|tok| store.authenticate_bearer(tok))
            .map(|info| (info, None))
    } else if let Some(code_val) = h.get(PAIRING_CODE_HEADER) {
        redeem_pairing_header(store, h, code_val, now_ms)
    } else {
        Err(HubError::Auth("missing authentication header"))
    };
    if res.is_err() && limiter.record_failure_is_limited(peer_ip, now_ms) {
        return Err(HubError::RateLimited);
    }
    res
}

fn redeem_pairing_header(
    store: &mut HubStore,
    h: &tungstenite::http::HeaderMap,
    code_val: &HeaderValue,
    now_ms: u64,
) -> Result<(DeviceInfo, Option<Zeroizing<String>>)> {
    let Ok(code) = code_val.to_str() else {
        store.record_failed_pairing_attempt(now_ms)?;
        return Err(HubError::Auth("invalid pairing code header"));
    };
    let Some(dev_id) = h.get(DEVICE_ID_HEADER).and_then(|v| v.to_str().ok()) else {
        store.record_failed_pairing_attempt(now_ms)?;
        return Err(HubError::Auth("missing device id"));
    };
    let name = h
        .get(DEVICE_NAME_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("Paired Peer");
    let req_node = match h.get(NODE_ID_HEADER) {
        Some(v) => {
            let Ok(s) = v.to_str() else {
                store.record_failed_pairing_attempt(now_ms)?;
                return Err(HubError::Auth("invalid node id header"));
            };
            s.trim()
        }
        None => "",
    };
    store
        .redeem_pairing_code_with_node(code.trim(), dev_id.trim(), name, req_node, now_ms)
        .map(|d| (d.info, Some(d.bearer_token)))
}

pub(crate) struct UpgradeCallback<'a> {
    pub(crate) shared: &'a SharedHub,
    pub(crate) peer_ip: Option<IpAddr>,
    pub(crate) authenticated: &'a mut Option<DeviceInfo>,
}

impl Callback for UpgradeCallback<'_> {
    fn on_request(self, req: &Request, mut response: Response) -> std::result::Result<Response, ErrorResponse> {
        let verified = {
            let mut st = self.shared.lock();
            let HubState { store, limiter, .. } = &mut *st;
            verify_request(store, limiter, self.peer_ip, req, unix_now_ms())
        };
        match verified {
            Ok((info, maybe_token)) => {
                if let Some(token) = maybe_token {
                    let Ok(mut tok_hdr) = HeaderValue::from_str(token.as_str()) else {
                        return Err(http_error(StatusCode::INTERNAL_SERVER_ERROR, "token header error"));
                    };
                    tok_hdr.set_sensitive(true);
                    response.headers_mut().insert(DEVICE_TOKEN_HEADER, tok_hdr);
                    if let Ok(id_hdr) = HeaderValue::from_str(&info.device_id) {
                        response.headers_mut().insert(DEVICE_ID_HEADER, id_hdr);
                    }
                }
                *self.authenticated = Some(info);
                Ok(response)
            }
            Err(HubError::RateLimited) => Err(http_error(StatusCode::TOO_MANY_REQUESTS, "rate limit exceeded")),
            Err(_) => Err(http_error(StatusCode::UNAUTHORIZED, "unauthorized")),
        }
    }
}

fn http_error(status: StatusCode, msg: &str) -> ErrorResponse {
    let mut resp = ErrorResponse::new(Some(msg.to_string()));
    *resp.status_mut() = status;
    resp
}
