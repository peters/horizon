//! Sealed, Ed25519-signed HTTP sender for an outbound push relay.

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use crypto_box::PublicKey;
use crypto_box::aead::OsRng;
use ring::signature::{Ed25519KeyPair, KeyPair as _};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::OutboundPush;

pub const AUTH_HEADER: &str = "Horizon-Push-Auth";
pub const SIGNING_PREFIX: &str = "horizon-push/v1";
pub const MAX_ENC_B64U: usize = 256;
pub const MAX_CT_B64U: usize = 3200;
pub const MAX_JSON_BODY_BYTES: usize = 8192;
pub const DEFAULT_TTL_SECS: u64 = 3600;
pub const DEFAULT_RETRY_AFTER_SECS: u64 = 15;
pub const MAX_RETRY_AFTER_SECS: u64 = 3600;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const SEAL_EPHEMERAL_KEY_BYTES: usize = 32;

/// Registered outbound relay destination for one paired away device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushTarget {
    pub relay_url: String,
    pub relay_device_id: String,
    pub sealing_public_key: [u8; 32],
    pub home_id: String,
}

/// Sensitive display metadata encrypted with the device's sealing public key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedPushBody {
    pub home_id: String,
    pub panel_label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_label: Option<String>,
    pub prompt_label: String,
    pub panel_unhandled_count: u32,
    pub home_unhandled_count: u32,
    pub digest_count: u32,
}

/// Wire JSON body posted to `/v1/phones/{id}/pushes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct RelayPushEnvelope {
    push_id: String,
    panel_collapse_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    enc: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ct: Option<String>,
    badge: u32,
    sound: bool,
    remove: bool,
    ttl: u64,
}

/// Result of one outbound push delivery attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryOutcome {
    /// Relay accepted (`202` sent, duplicate, or `no_token`).
    Delivered,
    /// Temporary condition (`409`, `429`, `5xx`, or transport failure); keep queued.
    RetryLater { retry_after_secs: u64 },
    /// Relay reported the push token is permanently gone (`410`).
    TokenGone,
    /// Relay refused the request (`400`, `401`, `403`, `404`).
    Rejected { status: u16 },
}

/// Errors building or validating an outbound relay request.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RelayError {
    #[error("relay URL must use https://")]
    InsecureUrl,
    #[error("relay URL must not contain a query string or fragment")]
    InvalidUrl,
    #[error("relay device ID is invalid")]
    InvalidDeviceId,
    #[error("home signing key is invalid")]
    InvalidSigningKey,
    #[error("payload sealing failed")]
    SealFailed,
    #[error("serialized push body exceeds relay bounds")]
    BodyTooLarge,
}

/// Encrypts `plaintext` with the device's X25519 sealing key and splits the
/// ephemeral public key (`enc`) from the ciphertext (`ct`) in base64url.
///
/// # Errors
///
/// Returns [`RelayError::SealFailed`] when serialization or encryption fails,
/// or [`RelayError::BodyTooLarge`] when encoded fields exceed relay caps.
pub fn seal_push_payload(sealing_key: &[u8; 32], plaintext: &SealedPushBody) -> Result<(String, String), RelayError> {
    let raw = serde_json::to_vec(plaintext).map_err(|_| RelayError::SealFailed)?;
    let recipient = PublicKey::from(*sealing_key);
    let sealed = recipient.seal(&mut OsRng, &raw).map_err(|_| RelayError::SealFailed)?;
    if sealed.len() <= SEAL_EPHEMERAL_KEY_BYTES {
        return Err(RelayError::SealFailed);
    }
    let (ephemeral, ciphertext) = sealed.split_at(SEAL_EPHEMERAL_KEY_BYTES);
    let enc = URL_SAFE_NO_PAD.encode(ephemeral);
    let ct = URL_SAFE_NO_PAD.encode(ciphertext);
    if enc.len() > MAX_ENC_B64U || ct.len() > MAX_CT_B64U {
        return Err(RelayError::BodyTooLarge);
    }
    Ok((enc, ct))
}

/// Produces the `Horizon-Push-Auth` header value (`<id>.<ts>.<sig>`) using the
/// home's Ed25519 seed.
///
/// # Errors
///
/// Returns [`RelayError::InvalidSigningKey`] if `seed` cannot construct a keypair.
pub fn sign_request(
    seed: &[u8; 32],
    home_key_id: &[u8; 16],
    method: &str,
    path_with_query: &str,
    ts: u64,
    body: &[u8],
) -> Result<String, RelayError> {
    let pair = Ed25519KeyPair::from_seed_unchecked(seed).map_err(|_| RelayError::InvalidSigningKey)?;
    let digest: [u8; 32] = Sha256::digest(body).into();
    let msg = canonical_message(method, path_with_query, ts, &digest);
    let sig = pair.sign(msg.as_bytes());
    let id_b64 = URL_SAFE_NO_PAD.encode(home_key_id);
    let sig_b64 = URL_SAFE_NO_PAD.encode(sig.as_ref());
    Ok(format!("{id_b64}.{ts}.{sig_b64}"))
}

/// Returns the base64url-encoded 32-byte Ed25519 public key for `seed`.
///
/// # Errors
///
/// Returns [`RelayError::InvalidSigningKey`] if `seed` cannot construct a keypair.
pub fn signing_public_key_b64u(seed: &[u8; 32]) -> Result<String, RelayError> {
    let pair = Ed25519KeyPair::from_seed_unchecked(seed).map_err(|_| RelayError::InvalidSigningKey)?;
    Ok(URL_SAFE_NO_PAD.encode(pair.public_key().as_ref()))
}

/// Builds the JSON push envelope for `POST /v1/phones/{id}/pushes`.
///
/// # Errors
///
/// Returns [`RelayError`] if sealing fails or the serialized JSON exceeds `MAX_JSON_BODY_BYTES`.
pub fn build_push_json(
    push: &OutboundPush,
    target: &PushTarget,
    home_unhandled_count: u32,
    ttl_secs: u64,
) -> Result<Vec<u8>, RelayError> {
    let (enc, ct) = if push.remove {
        (None, None)
    } else {
        let sealed = SealedPushBody {
            home_id: target.home_id.clone(),
            panel_label: push.panel_label.clone(),
            workspace_label: push.workspace_label.clone(),
            prompt_label: push.prompt_label.to_owned(),
            panel_unhandled_count: push.panel_unhandled_count,
            home_unhandled_count,
            digest_count: push.digest_count,
        };
        let (e, c) = seal_push_payload(&target.sealing_public_key, &sealed)?;
        (Some(e), Some(c))
    };
    let env = RelayPushEnvelope {
        push_id: URL_SAFE_NO_PAD.encode(push.push_id),
        panel_collapse_id: URL_SAFE_NO_PAD.encode(push.panel_collapse_id),
        enc,
        ct,
        badge: push.badge,
        sound: push.sound,
        remove: push.remove,
        ttl: ttl_secs,
    };
    let json = serde_json::to_vec(&env).map_err(|_| RelayError::BodyTooLarge)?;
    if json.len() > MAX_JSON_BODY_BYTES {
        return Err(RelayError::BodyTooLarge);
    }
    Ok(json)
}

/// Returns the canonical signing message string.
#[must_use]
pub fn canonical_message(method: &str, path_with_query: &str, ts: u64, body_sha256: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(20 + method.len() + path_with_query.len() + 20 + 64);
    out.push_str(SIGNING_PREFIX);
    out.push('\n');
    out.push_str(method);
    out.push('\n');
    out.push_str(path_with_query);
    out.push('\n');
    out.push_str(&ts.to_string());
    out.push('\n');
    for b in body_sha256 {
        out.push(HEX[usize::from(b >> 4)] as char);
        out.push(HEX[usize::from(b & 15)] as char);
    }
    out
}

/// Bounded HTTP client posting signed, sealed push bodies to the relay.
#[derive(Debug, Clone)]
pub struct RelayClient {
    agent: ureq::Agent,
    allow_loopback_http: bool,
}

impl Default for RelayClient {
    fn default() -> Self {
        Self::new()
    }
}

impl RelayClient {
    #[must_use]
    pub fn new() -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(REQUEST_TIMEOUT))
            .http_status_as_error(false)
            .build();
        Self {
            agent: config.into(),
            allow_loopback_http: false,
        }
    }

    #[cfg(test)]
    #[must_use]
    fn with_loopback_http() -> Self {
        let mut client = Self::new();
        client.allow_loopback_http = true;
        client
    }

    /// Posts one signed JSON push body to the target relay.
    ///
    /// # Errors
    ///
    /// Returns [`RelayError`] for non-HTTPS URLs (unless loopback in tests),
    /// invalid device IDs, or signing failures.
    pub fn send_signed(
        &self,
        target: &PushTarget,
        signing_seed: &[u8; 32],
        home_key_id: &[u8; 16],
        body: &[u8],
        now_unix_secs: u64,
    ) -> Result<DeliveryOutcome, RelayError> {
        let mut parsed = url::Url::parse(target.relay_url.trim()).map_err(|_| RelayError::InvalidUrl)?;
        let is_https = parsed.scheme() == "https";
        let is_loopback =
            self.allow_loopback_http && parsed.scheme() == "http" && parsed.host_str() == Some("127.0.0.1");
        if !is_https && !is_loopback {
            return Err(RelayError::InsecureUrl);
        }
        if parsed.host_str().is_none() || parsed.query().is_some() || parsed.fragment().is_some() {
            return Err(RelayError::InvalidUrl);
        }
        if target.relay_device_id.is_empty()
            || !target
                .relay_device_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(RelayError::InvalidDeviceId);
        }
        let prefix = parsed.path().trim_end_matches('/');
        let path = format!("{prefix}/v1/phones/{}/pushes", target.relay_device_id);
        parsed.set_path(&path);
        let url = parsed.to_string();
        let auth = sign_request(signing_seed, home_key_id, "POST", &path, now_unix_secs, body)?;
        let resp = self
            .agent
            .post(&url)
            .header("Content-Type", "application/json")
            .header(AUTH_HEADER, &auth)
            .send(body);
        let Ok(resp) = resp else {
            return Ok(DeliveryOutcome::RetryLater {
                retry_after_secs: DEFAULT_RETRY_AFTER_SECS,
            });
        };
        let status = resp.status().as_u16();
        let retry_after_secs = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map_or(DEFAULT_RETRY_AFTER_SECS, |s| s.clamp(1, MAX_RETRY_AFTER_SECS));
        Ok(match status {
            200..=299 => DeliveryOutcome::Delivered,
            409 | 429 | 500..=599 => DeliveryOutcome::RetryLater { retry_after_secs },
            410 => DeliveryOutcome::TokenGone,
            _ => DeliveryOutcome::Rejected { status },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto_box::SecretKey;
    use ring::signature::{ED25519, UnparsedPublicKey};
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn sample_push(remove: bool) -> OutboundPush {
        OutboundPush {
            push_id: [1; 16],
            panel_collapse_id: [2; 16],
            panel_label: "Agent One".into(),
            workspace_label: Some("Main".into()),
            prompt_label: "Question waiting",
            panel_unhandled_count: 1,
            badge: 2,
            sound: !remove,
            remove,
            digest_count: 1,
        }
    }

    #[test]
    fn seal_round_trips_and_signature_verifies_against_canonical_message() {
        let sk = SecretKey::generate(&mut OsRng);
        let pk_bytes = *sk.public_key().as_bytes();
        let target = PushTarget {
            relay_url: "https://relay.example".into(),
            relay_device_id: "device_1".into(),
            sealing_public_key: pk_bytes,
            home_id: "home-1".into(),
        };
        let body = build_push_json(&sample_push(false), &target, 3, DEFAULT_TTL_SECS).expect("json");
        let parsed: serde_json::Value = serde_json::from_slice(&body).expect("parse");
        let enc = URL_SAFE_NO_PAD
            .decode(parsed["enc"].as_str().expect("enc"))
            .expect("enc b64");
        let ct = URL_SAFE_NO_PAD
            .decode(parsed["ct"].as_str().expect("ct"))
            .expect("ct b64");
        let mut combined = enc;
        combined.extend_from_slice(&ct);
        let opened: SealedPushBody = serde_json::from_slice(&sk.unseal(&combined).expect("unseal")).expect("opened");
        assert_eq!(opened.home_id, "home-1");
        assert_eq!(opened.panel_label, "Agent One");
        assert_eq!(opened.home_unhandled_count, 3);

        // Silent remove omits enc/ct entirely.
        let remove_body = build_push_json(&sample_push(true), &target, 0, DEFAULT_TTL_SECS).expect("remove json");
        let remove_json: serde_json::Value = serde_json::from_slice(&remove_body).expect("parse");
        assert!(remove_json.get("enc").is_none());
        assert!(remove_json.get("ct").is_none());
        assert_eq!(remove_json["remove"], true);

        // Signature verifies against Ed25519 public key.
        let seed = [9u8; 32];
        let key_id = [4u8; 16];
        let header = sign_request(
            &seed,
            &key_id,
            "POST",
            "/v1/phones/device_1/pushes",
            1_700_000_000,
            &body,
        )
        .expect("sign");
        let mut parts = header.split('.');
        assert_eq!(parts.next().expect("id"), URL_SAFE_NO_PAD.encode(key_id));
        assert_eq!(parts.next().expect("ts"), "1700000000");
        let sig = URL_SAFE_NO_PAD.decode(parts.next().expect("sig")).expect("sig b64");
        assert!(parts.next().is_none());
        let pub_bytes = URL_SAFE_NO_PAD
            .decode(signing_public_key_b64u(&seed).expect("pub"))
            .expect("pub bytes");
        let digest: [u8; 32] = Sha256::digest(&body).into();
        let msg = canonical_message("POST", "/v1/phones/device_1/pushes", 1_700_000_000, &digest);
        UnparsedPublicKey::new(&ED25519, pub_bytes)
            .verify(msg.as_bytes(), &sig)
            .expect("valid sig");
    }

    #[test]
    fn relay_client_refuses_http_and_maps_status_codes() {
        let client = RelayClient::new();
        let target = PushTarget {
            relay_url: "http://relay.example".into(),
            relay_device_id: "d1".into(),
            sealing_public_key: [0; 32],
            home_id: "h1".into(),
        };
        assert_eq!(
            client.send_signed(&target, &[1; 32], &[2; 16], b"{}", 100),
            Err(RelayError::InsecureUrl)
        );
        let with_query = PushTarget {
            relay_url: "https://relay.example?x=1".into(),
            ..target.clone()
        };
        assert_eq!(
            client.send_signed(&with_query, &[1; 32], &[2; 16], b"{}", 100),
            Err(RelayError::InvalidUrl)
        );
        let with_fragment = PushTarget {
            relay_url: "https://relay.example#frag".into(),
            ..target.clone()
        };
        assert_eq!(
            client.send_signed(&with_fragment, &[1; 32], &[2; 16], b"{}", 100),
            Err(RelayError::InvalidUrl)
        );
    }

    #[test]
    fn relay_client_signs_full_prefixed_path() {
        let target = PushTarget {
            relay_url: "https://relay.example".into(),
            relay_device_id: "d1".into(),
            sealing_public_key: [0; 32],
            home_id: "h1".into(),
        };
        // Path-prefixed relay URL signs the exact full path sent on the wire.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind prefix");
        let addr = listener.local_addr().expect("addr prefix");
        let seed = [3u8; 32];
        let key_id = [4u8; 16];
        let body = b"{}";
        let expected_path = "/prefix/v1/phones/d1/pushes";
        let expected_auth = sign_request(&seed, &key_id, "POST", expected_path, 100, body).expect("expected auth");
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).expect("read");
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            stream
                .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                .expect("write");
            req
        });
        let prefix_target = PushTarget {
            relay_url: format!("http://{addr}/prefix/"),
            ..target.clone()
        };
        let got = RelayClient::with_loopback_http()
            .send_signed(&prefix_target, &seed, &key_id, body, 100)
            .expect("send prefix");
        let req_text = handle.join().expect("join");
        assert_eq!(got, DeliveryOutcome::Delivered);
        assert!(req_text.starts_with(&format!("POST {expected_path} HTTP/1.1")));
        assert!(req_text.to_ascii_lowercase().contains(&format!(
            "{}: {}",
            AUTH_HEADER.to_ascii_lowercase(),
            expected_auth.to_ascii_lowercase()
        )));
    }

    #[test]
    fn relay_client_maps_http_status_codes() {
        let target = PushTarget {
            relay_url: "https://relay.example".into(),
            relay_device_id: "d1".into(),
            sealing_public_key: [0; 32],
            home_id: "h1".into(),
        };

        for (status, extra_hdr, expected) in [
            (202, "", DeliveryOutcome::Delivered),
            (
                409,
                "Retry-After: 5\r\n",
                DeliveryOutcome::RetryLater { retry_after_secs: 5 },
            ),
            (
                429,
                "Retry-After: 42\r\n",
                DeliveryOutcome::RetryLater { retry_after_secs: 42 },
            ),
            (
                503,
                "",
                DeliveryOutcome::RetryLater {
                    retry_after_secs: DEFAULT_RETRY_AFTER_SECS,
                },
            ),
            (410, "", DeliveryOutcome::TokenGone),
            (401, "", DeliveryOutcome::Rejected { status: 401 }),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
            let addr = listener.local_addr().expect("addr");
            let handle = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let resp =
                    format!("HTTP/1.1 {status} Test\r\nContent-Length: 2\r\n{extra_hdr}Connection: close\r\n\r\n{{}}");
                stream.write_all(resp.as_bytes()).expect("write");
            });
            let loop_target = PushTarget {
                relay_url: format!("http://{addr}"),
                ..target.clone()
            };
            let got = RelayClient::with_loopback_http()
                .send_signed(&loop_target, &[1; 32], &[2; 16], b"{}", 100)
                .expect("send");
            handle.join().expect("join");
            assert_eq!(got, expected);
        }
    }
}
