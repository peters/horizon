use std::collections::HashMap;
use std::net::IpAddr;

use horizon_sync_protocol::DeviceRole;
use tungstenite::handshake::server::{Callback, ErrorResponse, Request, Response};
use tungstenite::http::{HeaderMap, HeaderValue, StatusCode};
use zeroize::Zeroizing;

use super::sha256_digest;
use crate::recovery;
use crate::server::{HubState, SharedHub, disconnect_device_sessions, finish_replacement};
use crate::store::HubStore;
use crate::{
    AUTH_RATE_WINDOW_MS, DEVICE_ID_HEADER, DEVICE_NAME_HEADER, DEVICE_ROLE_HEADER, DEVICE_TOKEN_HEADER, DeviceInfo,
    HubError, MAX_AUTH_FAILURES_PER_WINDOW, NODE_ID_HEADER, PAIRING_CODE_HEADER, Result, unix_now_ms,
};

const MAX_TRACKED_AUTH_IPS: usize = 256;

/// A device and the digest of the token that the upgrade accepted or issued.
///
/// A redeemed pairing code can replace that token before the session registers, so the
/// session compares the digest with the store again.
pub(crate) struct AuthenticatedDevice {
    pub(crate) info: DeviceInfo,
    pub(crate) token_sha256: [u8; 32],
}

fn role_header_value(role: DeviceRole) -> Option<&'static str> {
    match role {
        DeviceRole::Full => Some("full"),
        DeviceRole::ViewAndApprove => Some("view_and_approve"),
        DeviceRole::Unspecified => None,
    }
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

fn verify_request(
    store: &mut HubStore,
    limiter: &mut AuthRateLimiter,
    peer_ip: Option<IpAddr>,
    req: &Request,
    now_ms: u64,
) -> Result<(AuthenticatedDevice, Option<Zeroizing<String>>)> {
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
            .and_then(|tok| {
                let info = store.authenticate_bearer(tok)?;
                let token_sha256 = sha256_digest(tok);
                Ok((AuthenticatedDevice { info, token_sha256 }, None))
            })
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
    h: &HeaderMap,
    code_val: &HeaderValue,
    now_ms: u64,
) -> Result<(AuthenticatedDevice, Option<Zeroizing<String>>)> {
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
        .map(|d| {
            let token_sha256 = sha256_digest(&d.bearer_token);
            let dev = AuthenticatedDevice {
                info: d.info,
                token_sha256,
            };
            (dev, Some(d.bearer_token))
        })
}

fn recover(
    st: &mut HubState,
    shared: &SharedHub,
    req: &Request,
    response: &mut Response,
    now_ms: u64,
) -> Result<AuthenticatedDevice> {
    let h = req.headers();
    if h.contains_key(PAIRING_CODE_HEADER) {
        st.store.record_failed_pairing_attempt(now_ms)?;
        return Err(HubError::Auth("ambiguous authentication headers"));
    }
    if req
        .uri()
        .path_and_query()
        .map(tungstenite::http::uri::PathAndQuery::as_str)
        != Some("/sync")
        || h.get_all(recovery::HEADER).iter().count() != 1
        || h.get_all("Authorization").iter().count() != 1
        || [
            DEVICE_ID_HEADER,
            DEVICE_NAME_HEADER,
            DEVICE_ROLE_HEADER,
            DEVICE_TOKEN_HEADER,
            NODE_ID_HEADER,
        ]
        .iter()
        .any(|name| h.contains_key(*name))
    {
        return Err(HubError::Auth("ambiguous recovery request"));
    }
    let token = h
        .get("Authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(extract_bearer_token)
        .ok_or(HubError::Auth("missing recovery credential"))?;
    horizon_sync_protocol::validate_token_format(token)?;
    let value = h
        .get(recovery::HEADER)
        .and_then(|v| v.to_str().ok())
        .ok_or(HubError::Auth("invalid recovery header"))?;
    let receipt = recovery::authorize(&mut st.store, token, value, now_ms)?;
    if let Some(retired) = receipt.retired_id {
        finish_replacement(st, shared, &retired);
    }
    let headers = response.headers_mut();
    let mut ack = HeaderValue::from_str(&receipt.header).map_err(|_| HubError::Auth("invalid receipt"))?;
    ack.set_sensitive(true);
    headers.insert(recovery::HEADER, ack);
    headers.insert(
        DEVICE_ID_HEADER,
        HeaderValue::from_str(&receipt.info.device_id).map_err(|_| HubError::Auth("invalid device id"))?,
    );
    Ok(AuthenticatedDevice {
        info: receipt.info,
        token_sha256: sha256_digest(token),
    })
}

pub(crate) struct UpgradeCallback<'a> {
    pub(crate) shared: &'a SharedHub,
    pub(crate) peer_ip: Option<IpAddr>,
    pub(crate) authenticated: &'a mut Option<AuthenticatedDevice>,
}

impl Callback for UpgradeCallback<'_> {
    fn on_request(self, req: &Request, mut response: Response) -> std::result::Result<Response, ErrorResponse> {
        let verified = {
            let mut st = self.shared.lock();
            let now_ms = unix_now_ms();
            // The one-time viewer code must never provision a second publisher.
            let verified = if st.config.desktop_node.is_some()
                && (req.headers().get(NODE_ID_HEADER).is_some_and(|id| !id.is_empty())
                    || req.headers().contains_key(recovery::HEADER)
                    || (req.headers().contains_key(PAIRING_CODE_HEADER)
                        && req
                            .headers()
                            .get(DEVICE_ID_HEADER)
                            .and_then(|v| v.to_str().ok())
                            .is_some_and(crate::is_internal_home_publisher)))
            {
                Err(HubError::Auth("desktop session accepts viewers only"))
            } else if req.headers().contains_key(recovery::HEADER) {
                let result = recover(&mut st, self.shared, req, &mut response, now_ms);
                if result.is_err() && st.limiter.record_failure_is_limited(self.peer_ip, now_ms) {
                    Err(HubError::RateLimited)
                } else {
                    result.map(|device| (device, None))
                }
            } else {
                let HubState { store, limiter, .. } = &mut *st;
                verify_request(store, limiter, self.peer_ip, req, now_ms)
            };
            if let Ok((dev, Some(_))) = &verified {
                // The redeemed code replaced any earlier token of this device ID: close its sessions
                // under the same lock, before one of them handles another frame.
                disconnect_device_sessions(&mut st, self.shared, &dev.info.device_id);
            }
            verified
        };
        match verified {
            Ok((dev, maybe_token)) => {
                let Some(role_hdr) = role_header_value(dev.info.role) else {
                    return Err(http_error(StatusCode::UNAUTHORIZED, "unauthorized"));
                };
                response
                    .headers_mut()
                    .insert(DEVICE_ROLE_HEADER, HeaderValue::from_static(role_hdr));
                if let Some(token) = maybe_token {
                    let Ok(mut tok_hdr) = HeaderValue::from_str(token.as_str()) else {
                        return Err(http_error(StatusCode::INTERNAL_SERVER_ERROR, "token header error"));
                    };
                    tok_hdr.set_sensitive(true);
                    response.headers_mut().insert(DEVICE_TOKEN_HEADER, tok_hdr);
                    if let Ok(id_hdr) = HeaderValue::from_str(&dev.info.device_id) {
                        response.headers_mut().insert(DEVICE_ID_HEADER, id_hdr);
                    }
                }
                *self.authenticated = Some(dev);
                Ok(response)
            }
            Err(err) => {
                let (status, msg) = status_for_upgrade_error(&err);
                Err(http_error(status, msg))
            }
        }
    }
}

fn status_for_upgrade_error(err: &HubError) -> (StatusCode, &'static str) {
    match err {
        HubError::RateLimited => (StatusCode::TOO_MANY_REQUESTS, "rate limit exceeded"),
        HubError::Auth(_) | HubError::Validation(_) => (StatusCode::UNAUTHORIZED, "unauthorized"),
        HubError::Io(_) | HubError::Sqlite(_) | HubError::WebSocket(_) | HubError::Codec(_) | HubError::Config(_) => {
            (StatusCode::SERVICE_UNAVAILABLE, "hub temporarily unavailable")
        }
    }
}

fn http_error(status: StatusCode, msg: &str) -> ErrorResponse {
    let mut resp = ErrorResponse::new(Some(msg.to_string()));
    *resp.status_mut() = status;
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_header_value_maps_valid_roles_and_rejects_unspecified() {
        assert_eq!(role_header_value(DeviceRole::Full), Some("full"));
        assert_eq!(role_header_value(DeviceRole::ViewAndApprove), Some("view_and_approve"));
        assert_eq!(role_header_value(DeviceRole::Unspecified), None);
    }

    #[test]
    fn status_for_upgrade_error_distinguishes_auth_rate_limit_and_transient_store_errors() {
        assert_eq!(
            status_for_upgrade_error(&HubError::RateLimited).0,
            StatusCode::TOO_MANY_REQUESTS
        );
        assert_eq!(
            status_for_upgrade_error(&HubError::Auth("bad token")).0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            status_for_upgrade_error(&HubError::Io(std::io::Error::other("disk busy"))).0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            status_for_upgrade_error(&HubError::Sqlite(rusqlite::Error::InvalidQuery)).0,
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
}
