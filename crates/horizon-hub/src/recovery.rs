//! Offline signatures for replacing a group of active away pairings.

mod registration;

use curve25519_dalek::edwards::CompressedEdwardsY;
use ring::rand::SystemRandom;
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair as _, UnparsedPublicKey};
use sha2::{Digest as _, Sha256};
use zeroize::Zeroizing;

pub(crate) use self::registration::authorize;
use crate::auth::sha256_digest;
use crate::{HubError, Result};

pub(crate) const HEADER: &str = "x-horizon-recovery";
const TRUST: &str = "horizon-trust-v1";
const APPROVE: &str = "horizon-approve-v1";
const CHECK: &str = "horizon-check-v1";
const MAX_GROUP: usize = 8;
const LIFETIME_SECS: u64 = 600;
// Stay inside the verifier's hard limit even if the signing clock runs slightly ahead.
const SIGNING_WINDOW_SECS: u64 = LIFETIME_SECS - 30;
const REFUSED: HubError = HubError::Auth("invalid recovery request");

/// The private computer holds this key. A home stores only its public part.
pub struct RecoveryKey(Ed25519KeyPair);

impl RecoveryKey {
    /// Make a private PKCS#8 key for a new computer.
    ///
    /// # Errors
    /// Returns an error when the system cannot supply key material.
    pub fn generate() -> Result<Zeroizing<Vec<u8>>> {
        Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .map(|key| Zeroizing::new(key.as_ref().to_vec()))
            .map_err(|_| HubError::Auth("cannot create a recovery key"))
    }

    /// # Errors
    /// Refuses an invalid or inconsistent private key.
    pub fn load(data: &[u8]) -> Result<Self> {
        Ed25519KeyPair::from_pkcs8(data)
            .map(Self)
            .map_err(|_| HubError::Auth("cannot read the recovery key"))
    }

    /// Short public display value. Each home pins the full key.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        let prefix = hex::encode(&Sha256::digest(self.0.public_key().as_ref())[..6]);
        format!("{}-{}-{}", &prefix[..4], &prefix[4..8], &prefix[8..])
    }

    #[must_use]
    pub fn setup(&self, now_secs: u64) -> String {
        self.sign(
            &format!("{TRUST}:{}", hex::encode(self.0.public_key().as_ref())),
            now_secs,
        )
    }

    /// Sign a request read directly from the replacement device.
    ///
    /// # Errors
    /// Refuses an invalid count or reference.
    pub fn approve(&self, request: &str, now_secs: u64) -> Result<String> {
        let (count, reference) = request.split_once('-').ok_or(REFUSED)?;
        group_size(count)?;
        exact_hex(reference, 32)?;
        Ok(self.sign(&format!("{APPROVE}:{count}:{reference}"), now_secs))
    }

    fn sign(&self, text: &str, now_secs: u64) -> String {
        let body = format!("{text}:{}", now_secs.saturating_add(SIGNING_WINDOW_SECS));
        let signature = self.0.sign(body.as_bytes());
        format!("{body}:{}", hex::encode(signature.as_ref()))
    }
}

fn group_size(text: &str) -> Result<usize> {
    let count = text.parse::<usize>().map_err(|_| REFUSED)?;
    if text.len() == 1 && (1..=MAX_GROUP).contains(&count) {
        Ok(count)
    } else {
        Err(REFUSED)
    }
}

fn exact_hex(text: &str, length: usize) -> Result<()> {
    if text.len() == length && text.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
        Ok(())
    } else {
        Err(REFUSED)
    }
}

fn verify(key: &[u8; 32], signed: &str, now_secs: u64) -> Result<()> {
    let (body, signature) = signed.rsplit_once(':').ok_or(REFUSED)?;
    let (_, expiry) = body.rsplit_once(':').ok_or(REFUSED)?;
    let until = expiry.parse::<u64>().map_err(|_| REFUSED)?;
    if until.to_string() != expiry || until <= now_secs || until - now_secs > LIFETIME_SECS {
        return Err(REFUSED);
    }
    exact_hex(signature, 128)?;
    let signature = hex::decode(signature).map_err(|_| REFUSED)?;
    UnparsedPublicKey::new(&ED25519, key)
        .verify(body.as_bytes(), &signature)
        .map_err(|_| REFUSED)
}

fn setup_key(text: &str, now_secs: u64) -> Result<[u8; 32]> {
    let mut fields = text.split(':');
    let key = fields.nth(1).ok_or(REFUSED)?;
    if fields.count() != 2 {
        return Err(REFUSED);
    }
    exact_hex(key, 64)?;
    let mut bytes = [0; 32];
    hex::decode_to_slice(key, &mut bytes).map_err(|_| REFUSED)?;
    let point = CompressedEdwardsY(bytes).decompress().ok_or(REFUSED)?;
    if point.is_small_order() || !point.is_torsion_free() || point.compress().to_bytes() != bytes {
        return Err(REFUSED);
    }
    verify(&bytes, text, now_secs)?;
    Ok(bytes)
}

fn credential_handle(token: &str) -> String {
    let digest = Sha256::new()
        .chain_update(b"horizon-handle-v1:")
        .chain_update(token.as_bytes())
        .finalize();
    hex::encode(&digest[..16])
}

struct Replacement<'a> {
    signed: &'a str,
    old_handle: &'a str,
}

impl<'a> Replacement<'a> {
    fn parse(text: &'a str, token_hash: &[u8; 32]) -> Result<Self> {
        let (prefix, leaves) = text.rsplit_once(':').ok_or(REFUSED)?;
        let (signed, old_handle) = prefix.rsplit_once(':').ok_or(REFUSED)?;
        let mut fields = signed.split(':');
        let count = group_size(fields.nth(1).ok_or(REFUSED)?)?;
        let reference = fields.next().ok_or(REFUSED)?;
        if fields.count() != 2 {
            return Err(REFUSED);
        }
        exact_hex(old_handle, 32)?;
        exact_hex(leaves, count * 64)?;
        let batch = sha256_digest(&format!("horizon-batch-v1:{leaves}"));
        if hex::encode(&batch[..16]) != reference {
            return Err(REFUSED);
        }
        let leaf = hex::encode(sha256_digest(&format!(
            "horizon-replace-v1:{old_handle}:{}",
            hex::encode(token_hash)
        )));
        let mut entries = leaves.as_bytes().as_chunks::<64>().0.iter();
        if !entries.clone().any(|entry| entry.as_slice() == leaf.as_bytes()) {
            return Err(REFUSED);
        }
        while let Some(entry) = entries.next() {
            if entries.clone().any(|other| other == entry) {
                return Err(REFUSED);
            }
        }
        Ok(Self { signed, old_handle })
    }
}
