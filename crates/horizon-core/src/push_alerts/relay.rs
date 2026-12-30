//! Sealed, Ed25519-signed HTTP sender for an outbound push relay.

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::agreement::{EphemeralPrivateKey, UnparsedPublicKey, X25519, agree_ephemeral};
use ring::hkdf::{HKDF_SHA256, Salt};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{Ed25519KeyPair, KeyPair as _};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{MAX_ID_BYTES, OutboundPush, PushSubject};

pub const AUTH_HEADER: &str = "Horizon-Push-Auth";
pub const SIGNING_PREFIX: &str = "horizon-push/v1";
pub const SEAL_HKDF_SALT: &[u8] = b"horizon-push-seal/v1";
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
    /// Paired device that registered the target, from its authenticated session.
    /// `None` in a store of an earlier version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_device_id: Option<String>,
}

impl PushTarget {
    /// Whether both targets reach the same device with the same sealing key. The owner has no part in it.
    pub(super) fn same_destination(&self, other: &Self) -> bool {
        self.relay_url == other.relay_url
            && self.relay_device_id == other.relay_device_id
            && self.sealing_public_key == other.sealing_public_key
            && self.home_id == other.home_id
    }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u64>,
}

impl SealedPushBody {
    fn set_subject(&mut self, subject: Option<&PushSubject>) {
        match subject {
            Some(PushSubject::Question { question_id, panel_id }) => {
                self.kind = Some("question".to_owned());
                self.question_id = Some(question_id.clone());
                self.panel_id = Some(panel_id.clone());
            }
            Some(PushSubject::Ready { repository, number }) => {
                self.kind = Some("ready".to_owned());
                self.repository = Some(repository.clone());
                self.number = Some(*number);
            }
            Some(PushSubject::Notice { panel_id }) => {
                self.kind = Some("notice".to_owned());
                self.panel_id = Some(panel_id.clone());
            }
            None => {}
        }
    }
}

/// Wire JSON body posted to `/v1/phones/{id}/pushes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct RelayPushEnvelope {
    push_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    panel_collapse_id: Option<String>,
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
    /// Relay refused the request (`400`, `401`, `403`, `404`, or `3xx` redirect).
    Rejected { status: u16 },
}

/// Errors building or validating an outbound relay request.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RelayError {
    #[error("relay URL must use https://")]
    InsecureUrl,
    #[error("relay URL must not contain userinfo, a query string, or a fragment")]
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

/// Seals `plaintext` bytes using a pre-agreed X25519 shared secret, HKDF-SHA256
/// (`salt = "horizon-push-seal/v1"`, `info = ephemeral_pub || recipient_sealing_key`),
/// and ChaCha20-Poly1305 with `aad = ephemeral_pub`.
///
/// Returns `(enc, ct)` in base64url without padding where `enc` is the 32-byte
/// ephemeral X25519 public key (43 chars) and `ct` is `nonce[12] || ciphertext || tag[16]`.
pub(crate) fn seal_push_payload_with_shared_secret(
    shared_secret: &[u8],
    ephemeral_pub: &[u8; SEAL_EPHEMERAL_KEY_BYTES],
    recipient_sealing_key: &[u8; SEAL_EPHEMERAL_KEY_BYTES],
    nonce_bytes: [u8; NONCE_LEN],
    plaintext: &SealedPushBody,
) -> Result<(String, String), RelayError> {
    let raw = serde_json::to_vec(plaintext).map_err(|_| RelayError::SealFailed)?;
    let prk = Salt::new(HKDF_SHA256, SEAL_HKDF_SALT).extract(shared_secret);
    let info: [&[u8]; 2] = [ephemeral_pub.as_slice(), recipient_sealing_key.as_slice()];
    let okm = prk
        .expand(&info, &CHACHA20_POLY1305)
        .map_err(|_| RelayError::SealFailed)?;
    let key = LessSafeKey::new(UnboundKey::from(okm));
    let mut in_out = Vec::with_capacity(NONCE_LEN + raw.len() + CHACHA20_POLY1305.tag_len());
    in_out.extend_from_slice(&nonce_bytes);
    in_out.extend_from_slice(&raw);
    let tag = key
        .seal_in_place_separate_tag(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(ephemeral_pub.as_slice()),
            &mut in_out[NONCE_LEN..],
        )
        .map_err(|_| RelayError::SealFailed)?;
    in_out.extend_from_slice(tag.as_ref());
    let enc = URL_SAFE_NO_PAD.encode(ephemeral_pub);
    let ct = URL_SAFE_NO_PAD.encode(&in_out);
    if enc.len() > MAX_ENC_B64U || ct.len() > MAX_CT_B64U {
        return Err(RelayError::BodyTooLarge);
    }
    Ok((enc, ct))
}

/// Encrypts `plaintext` with the device's X25519 sealing key using ephemeral X25519,
/// HKDF-SHA256 (`horizon-push-seal/v1`), and ChaCha20-Poly1305, returning base64url
/// `(enc, ct)`.
///
/// # Errors
///
/// Returns [`RelayError::SealFailed`] when serialization, key agreement, or
/// encryption fails, or [`RelayError::BodyTooLarge`] when encoded fields exceed
/// relay caps.
pub fn seal_push_payload(sealing_key: &[u8; 32], plaintext: &SealedPushBody) -> Result<(String, String), RelayError> {
    let rng = SystemRandom::new();
    let ephemeral_priv = EphemeralPrivateKey::generate(&X25519, &rng).map_err(|_| RelayError::SealFailed)?;
    let ephemeral_pub_bytes = ephemeral_priv
        .compute_public_key()
        .map_err(|_| RelayError::SealFailed)?;
    let ephemeral_pub: [u8; SEAL_EPHEMERAL_KEY_BYTES] = ephemeral_pub_bytes
        .as_ref()
        .try_into()
        .map_err(|_| RelayError::SealFailed)?;
    let mut nonce_bytes = [0u8; NONCE_LEN];
    rng.fill(&mut nonce_bytes).map_err(|_| RelayError::SealFailed)?;
    agree_ephemeral(
        ephemeral_priv,
        &UnparsedPublicKey::new(&X25519, sealing_key),
        |shared_secret| {
            seal_push_payload_with_shared_secret(shared_secret, &ephemeral_pub, sealing_key, nonce_bytes, plaintext)
        },
    )
    .map_err(|_| RelayError::SealFailed)?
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
    let id_b64 = home_key_id_b64u(home_key_id);
    let sig_b64 = URL_SAFE_NO_PAD.encode(sig.as_ref());
    Ok(format!("{id_b64}.{ts}.{sig_b64}"))
}

/// Returns the base64url-encoded 16-byte home key identifier.
#[must_use]
pub fn home_key_id_b64u(home_key_id: &[u8; 16]) -> String {
    URL_SAFE_NO_PAD.encode(home_key_id)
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
        let mut sealed = SealedPushBody {
            home_id: target.home_id.clone(),
            panel_label: push.panel_label.clone(),
            workspace_label: push.workspace_label.clone(),
            prompt_label: push.prompt_label.as_ref().to_owned(),
            panel_unhandled_count: push.panel_unhandled_count,
            home_unhandled_count,
            digest_count: push.digest_count,
            kind: None,
            question_id: None,
            panel_id: None,
            repository: None,
            number: None,
        };
        sealed.set_subject(push.subject.as_ref());
        let (e, c) = seal_push_payload(&target.sealing_public_key, &sealed)?;
        (Some(e), Some(c))
    };
    let env = RelayPushEnvelope {
        push_id: URL_SAFE_NO_PAD.encode(push.push_id),
        panel_collapse_id: push.panel_collapse_id.map(|id| URL_SAFE_NO_PAD.encode(id)),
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

fn validate_relay_url(raw: &str, allow_loopback_http: bool) -> Result<url::Url, RelayError> {
    let parsed = url::Url::parse(raw.trim()).map_err(|_| RelayError::InvalidUrl)?;
    let is_https = parsed.scheme() == "https";
    let is_loopback = allow_loopback_http && parsed.scheme() == "http" && parsed.host_str() == Some("127.0.0.1");
    if !is_https && !is_loopback {
        return Err(RelayError::InsecureUrl);
    }
    if parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(RelayError::InvalidUrl);
    }
    Ok(parsed)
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
            .max_redirects(0)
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
    /// URLs with userinfo/query/fragment, invalid device IDs, or signing failures.
    pub fn send_signed(
        &self,
        target: &PushTarget,
        signing_seed: &[u8; 32],
        home_key_id: &[u8; 16],
        body: &[u8],
        now_unix_secs: u64,
    ) -> Result<DeliveryOutcome, RelayError> {
        let mut parsed = validate_relay_url(&target.relay_url, self.allow_loopback_http)?;
        if target.relay_device_id.is_empty()
            || target.relay_device_id.len() > MAX_ID_BYTES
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
pub(crate) mod tests {
    use super::*;
    use ring::signature::{ED25519, UnparsedPublicKey as SigPublicKey};
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn sample_push(remove: bool) -> OutboundPush {
        OutboundPush {
            push_id: [1; 16],
            panel_collapse_id: Some([2; 16]),
            panel_label: "Agent One".into(),
            workspace_label: Some("Main".into()),
            prompt_label: std::borrow::Cow::Borrowed("Question waiting"),
            panel_unhandled_count: 1,
            badge: 2,
            sound: !remove,
            remove,
            digest_count: 1,
            subject: None,
        }
    }

    pub(crate) fn unseal_with_shared_secret(
        shared_secret: &[u8],
        ephemeral_pub: &[u8; 32],
        recipient_pub: &[u8; 32],
        ct_b64u: &str,
    ) -> SealedPushBody {
        let mut raw = URL_SAFE_NO_PAD.decode(ct_b64u).expect("ct b64");
        assert!(raw.len() > NONCE_LEN + CHACHA20_POLY1305.tag_len());
        let nonce_bytes: [u8; NONCE_LEN] = raw[..NONCE_LEN].try_into().expect("nonce");
        let prk = Salt::new(HKDF_SHA256, SEAL_HKDF_SALT).extract(shared_secret);
        let info: [&[u8]; 2] = [ephemeral_pub.as_slice(), recipient_pub.as_slice()];
        let okm = prk.expand(&info, &CHACHA20_POLY1305).expect("hkdf expand");
        let key = LessSafeKey::new(UnboundKey::from(okm));
        let plaintext = key
            .open_in_place(
                Nonce::assume_unique_for_key(nonce_bytes),
                Aad::from(ephemeral_pub.as_slice()),
                &mut raw[NONCE_LEN..],
            )
            .expect("open chacha20-poly1305");
        serde_json::from_slice(plaintext).expect("parse sealed json")
    }

    fn decode_hex<const N: usize>(hex: &str) -> [u8; N] {
        assert_eq!(hex.len(), N * 2);
        let mut out = [0u8; N];
        for (idx, chunk) in hex.as_bytes().as_chunks::<2>().0.iter().enumerate() {
            let s = std::str::from_utf8(chunk).expect("utf8");
            out[idx] = u8::from_str_radix(s, 16).expect("hex");
        }
        out
    }

    #[test]
    fn seal_round_trips_and_signature_verifies_against_canonical_message() {
        let rng = SystemRandom::new();
        let recipient_priv = EphemeralPrivateKey::generate(&X25519, &rng).expect("recipient key");
        let recipient_pub: [u8; 32] = recipient_priv
            .compute_public_key()
            .expect("recipient pub")
            .as_ref()
            .try_into()
            .expect("32 bytes");
        let target = PushTarget {
            relay_url: "https://relay.example".into(),
            relay_device_id: "-device_1".into(),
            sealing_public_key: recipient_pub,
            home_id: "home-1".into(),
            owner_device_id: None,
        };
        let body = build_push_json(&sample_push(false), &target, 3, DEFAULT_TTL_SECS).expect("json");
        let parsed: serde_json::Value = serde_json::from_slice(&body).expect("parse");
        let enc_str = parsed["enc"].as_str().expect("enc");
        let ct_str = parsed["ct"].as_str().expect("ct");
        assert_eq!(enc_str.len(), 43);
        let enc_bytes: [u8; 32] = URL_SAFE_NO_PAD
            .decode(enc_str)
            .expect("enc b64")
            .try_into()
            .expect("32 bytes");
        let opened = agree_ephemeral(
            recipient_priv,
            &UnparsedPublicKey::new(&X25519, &enc_bytes),
            |shared_secret| unseal_with_shared_secret(shared_secret, &enc_bytes, &recipient_pub, ct_str),
        )
        .expect("agree");
        assert_eq!(opened.home_id, "home-1");
        assert_eq!(opened.panel_label, "Agent One");
        assert_eq!(opened.home_unhandled_count, 3);

        // Low-order all-zero X25519 public key is rejected by agreement.
        assert_eq!(seal_push_payload(&[0u8; 32], &opened), Err(RelayError::SealFailed));

        // Silent remove omits enc/ct entirely; badge-only clear also omits panel_collapse_id.
        let remove_body = build_push_json(&sample_push(true), &target, 0, DEFAULT_TTL_SECS).expect("remove json");
        let remove_json: serde_json::Value = serde_json::from_slice(&remove_body).expect("parse");
        assert!(remove_json.get("enc").is_none());
        assert!(remove_json.get("ct").is_none());
        assert!(remove_json.get("panel_collapse_id").is_some());
        assert_eq!(remove_json["remove"], true);

        let mut badge_only = sample_push(true);
        badge_only.panel_collapse_id = None;
        let badge_body = build_push_json(&badge_only, &target, 1, DEFAULT_TTL_SECS).expect("badge json");
        let badge_json: serde_json::Value = serde_json::from_slice(&badge_body).expect("parse");
        assert!(badge_json.get("panel_collapse_id").is_none());
        assert_eq!(badge_json["remove"], true);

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
        assert_eq!(parts.next().expect("id"), home_key_id_b64u(&key_id));
        assert_eq!(parts.next().expect("ts"), "1700000000");
        let sig = URL_SAFE_NO_PAD.decode(parts.next().expect("sig")).expect("sig b64");
        assert!(parts.next().is_none());
        let pub_bytes = URL_SAFE_NO_PAD
            .decode(signing_public_key_b64u(&seed).expect("pub"))
            .expect("pub bytes");
        let digest: [u8; 32] = Sha256::digest(&body).into();
        let msg = canonical_message("POST", "/v1/phones/device_1/pushes", 1_700_000_000, &digest);
        SigPublicKey::new(&ED25519, pub_bytes)
            .verify(msg.as_bytes(), &sig)
            .expect("valid sig");
    }

    #[test]
    fn seal_matches_deterministic_rfc7748_interop_vector() {
        // RFC 7748 Section 6.1 X25519 keypair and shared secret:
        // ephemeral_priv: 77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a
        // recipient_priv: 5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb
        let ephemeral_pub = decode_hex::<32>("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a");
        let recipient_pub = decode_hex::<32>("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f");
        let shared_secret = decode_hex::<32>("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");
        let nonce = decode_hex::<NONCE_LEN>("000102030405060708090a0b");
        let body = SealedPushBody {
            home_id: "home-1".into(),
            panel_label: "Agent One".into(),
            workspace_label: Some("Main".into()),
            prompt_label: "Question waiting".into(),
            panel_unhandled_count: 1,
            home_unhandled_count: 3,
            digest_count: 1,
            kind: None,
            question_id: None,
            panel_id: None,
            repository: None,
            number: None,
        };
        let (enc, ct) =
            seal_push_payload_with_shared_secret(&shared_secret, &ephemeral_pub, &recipient_pub, nonce, &body)
                .expect("deterministic seal");
        assert_eq!(enc, "hSDwCYkwp1R0i33ctD73Wg2_Og0mOBr066SpjqqbTmo");
        assert_eq!(
            ct,
            "AAECAwQFBgcICQoLe_LtRCg9WbMkLVlbOtetl6-kyrXl5EH6kwGyPXrDVYh7KLuHi2nxfUptO4BteCabJS9B7cDObA2Ycy6HofgBsfo6uV2aJ3uIXQ-HvAq5HKzE4RSWD8utlQmOcUJa-hOoFNq9NgDX6ZnTUau50pIk-r10LRWRX5-qzUV1AGS7ggHS0IhOYfCQ_i0nF2WD01KWPsdz3Z7fOZwzepcs4BoZ263yMKN7naMiw_Qe980xlM-NPZMMKrGP_DSBM95h"
        );
        let opened = unseal_with_shared_secret(&shared_secret, &ephemeral_pub, &recipient_pub, &ct);
        assert_eq!(opened, body);
    }

    #[test]
    fn sealed_body_includes_question_subject_omits_for_permission_and_fits_max_ct() {
        let ephemeral_pub = decode_hex::<32>("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a");
        let recipient_pub = decode_hex::<32>("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f");
        let shared_secret = decode_hex::<32>("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");
        let nonce = decode_hex::<NONCE_LEN>("000102030405060708090a0b");

        let perm = SealedPushBody {
            home_id: "home-1".into(),
            panel_label: "Agent One".into(),
            workspace_label: Some("Main".into()),
            prompt_label: "Permission needed".into(),
            panel_unhandled_count: 1,
            home_unhandled_count: 1,
            digest_count: 1,
            kind: None,
            question_id: None,
            panel_id: None,
            repository: None,
            number: None,
        };
        let perm_json = serde_json::to_value(&perm).expect("json");
        assert!(
            ["kind", "question_id", "panel_id", "repository", "number"]
                .iter()
                .all(|k| perm_json.get(k).is_none())
        );

        let recipient_priv = EphemeralPrivateKey::generate(&X25519, &SystemRandom::new()).expect("key");
        let pub_bytes: [u8; 32] = recipient_priv
            .compute_public_key()
            .expect("pub")
            .as_ref()
            .try_into()
            .expect("32");
        let target = PushTarget {
            relay_url: "https://relay.example".into(),
            relay_device_id: "dev_1".into(),
            sealing_public_key: pub_bytes,
            home_id: "home-1".into(),
            owner_device_id: None,
        };
        let mut q_push = sample_push(false);
        q_push.prompt_label = std::borrow::Cow::Owned("Should I deploy example/board?".into());
        q_push.subject = Some(PushSubject::Question {
            question_id: "0123456789abcdef".into(),
            panel_id: "panel-1".into(),
        });
        let parsed: serde_json::Value =
            serde_json::from_slice(&build_push_json(&q_push, &target, 1, DEFAULT_TTL_SECS).expect("push"))
                .expect("json");
        let enc: [u8; 32] = URL_SAFE_NO_PAD
            .decode(parsed["enc"].as_str().expect("enc"))
            .expect("b64")
            .try_into()
            .expect("32");
        let opened = agree_ephemeral(recipient_priv, &UnparsedPublicKey::new(&X25519, &enc), |ss| {
            unseal_with_shared_secret(ss, &enc, &pub_bytes, parsed["ct"].as_str().expect("ct"))
        })
        .expect("agree");
        assert_eq!(
            (
                opened.kind.as_deref(),
                opened.question_id.as_deref(),
                opened.panel_id.as_deref()
            ),
            (Some("question"), Some("0123456789abcdef"), Some("panel-1"))
        );
        assert_eq!(opened.prompt_label, "Should I deploy example/board?");

        for prompt_label in ["\u{1F600}".repeat(240), "\"".repeat(240)] {
            let max_body = SealedPushBody {
                home_id: "h".repeat(MAX_ID_BYTES),
                panel_label: "\u{1F600}".repeat(super::super::MAX_LABEL_CHARS),
                workspace_label: Some("\u{1F600}".repeat(super::super::MAX_LABEL_CHARS)),
                prompt_label,
                kind: Some("question".into()),
                question_id: Some("a".repeat(64)),
                panel_id: Some("p".repeat(MAX_ID_BYTES)),
                ..perm.clone()
            };
            let (_, ct) =
                seal_push_payload_with_shared_secret(&shared_secret, &ephemeral_pub, &recipient_pub, nonce, &max_body)
                    .expect("fits within MAX_CT_B64U");
            assert!(ct.len() <= MAX_CT_B64U);
        }
    }

    #[test]
    fn relay_client_refuses_insecure_userinfo_query_fragment_and_redirects() {
        let client = RelayClient::new();
        let target = PushTarget {
            relay_url: "http://relay.example".into(),
            relay_device_id: "d1".into(),
            sealing_public_key: [0; 32],
            home_id: "h1".into(),
            owner_device_id: None,
        };
        assert_eq!(
            client.send_signed(&target, &[1; 32], &[2; 16], b"{}", 100),
            Err(RelayError::InsecureUrl)
        );
        for bad_url in [
            "https://relay.example?x=1",
            "https://relay.example#frag",
            "https://user@relay.example",
            "https://user:pass@relay.example/prefix",
            "https://:pass@relay.example",
        ] {
            let bad = PushTarget {
                relay_url: bad_url.into(),
                ..target.clone()
            };
            assert_eq!(
                client.send_signed(&bad, &[1; 32], &[2; 16], b"{}", 100),
                Err(RelayError::InvalidUrl),
                "expected InvalidUrl for {bad_url}"
            );
        }

        // Redirects (307/308) must never be followed or leak Horizon-Push-Auth to another origin.
        for status in [307u16, 308u16] {
            let trap = TcpListener::bind("127.0.0.1:0").expect("bind trap");
            trap.set_nonblocking(true).expect("nonblocking trap");
            let trap_addr = trap.local_addr().expect("trap addr");

            let listener = TcpListener::bind("127.0.0.1:0").expect("bind redir");
            let addr = listener.local_addr().expect("addr redir");
            let handle = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 {status} Redirect\r\nLocation: http://{trap_addr}/steal\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                stream.write_all(resp.as_bytes()).expect("write");
            });
            let redir_target = PushTarget {
                relay_url: format!("http://{addr}"),
                ..target.clone()
            };
            let outcome = RelayClient::with_loopback_http()
                .send_signed(&redir_target, &[1; 32], &[2; 16], b"{}", 100)
                .expect("send redirect");
            handle.join().expect("join");
            assert_eq!(outcome, DeliveryOutcome::Rejected { status });
            assert!(
                trap.accept().is_err(),
                "redirect target received unexpected connection for status {status}"
            );
        }
    }

    #[test]
    fn relay_client_signs_full_prefixed_path() {
        let target = PushTarget {
            relay_url: "https://relay.example".into(),
            relay_device_id: "d1".into(),
            sealing_public_key: [0; 32],
            home_id: "h1".into(),
            owner_device_id: None,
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
            owner_device_id: None,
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
