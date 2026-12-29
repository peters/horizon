//! A short invitation can ask to pair. It cannot receive a frame. Both ends
//! show a fresh number before the local owner confirms the candidate.
use std::io;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use super::super::{Peer, mode};
use super::{DigestBytes, invalid};

pub(super) fn hex(data: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(data.len() * 2);
    for b in data {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn decode(s: &str) -> io::Result<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.bytes().all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f')) {
        return Err(invalid());
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| invalid()))
        .collect()
}

fn validate_name(encoded: &str) -> io::Result<()> {
    if !(2..=96).contains(&encoded.len()) {
        return Err(invalid());
    }
    let bytes = decode(encoded)?;
    let name = str::from_utf8(&bytes).map_err(|_| invalid())?;
    if name.trim() != name
        || name.chars().any(|c| {
            c.is_control()
                || matches!(c,
        '\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        })
    {
        return Err(invalid());
    }
    Ok(())
}

fn random<const N: usize>() -> io::Result<Zeroizing<[u8; N]>> {
    let mut bytes = Zeroizing::new([0; N]);
    rustls::crypto::aws_lc_rs::default_provider()
        .secure_random
        .fill(bytes.as_mut())
        .map_err(|_| invalid())?;
    Ok(bytes)
}

pub(super) struct Offer {
    hash: DigestBytes,
    pub expires: Instant,
}

impl Offer {
    pub fn new(
        ip: Ipv4Addr,
        pin: &DigestBytes,
        name: &str,
        control: bool,
        now: Instant,
    ) -> io::Result<(Self, Zeroizing<String>)> {
        validate_name(name)?;
        let proof = random::<32>()?;
        let hash = Sha256::digest(proof.as_ref()).into();
        let credential = Zeroizing::new(hex(proof.as_ref()));
        let link = Zeroizing::new(format!(
            "QR horizon://desktop?v=1&ip={ip}&pin={}&invite={}&mode={}&name={name}\n",
            hex(pin),
            credential.as_str(),
            mode(control)
        ));
        Ok((
            Self {
                hash,
                expires: now + Duration::from_mins(2),
            },
            link,
        ))
    }

    pub fn matches(&self, digest: &DigestBytes) -> bool {
        self.hash.ct_eq(digest).into()
    }
}

pub(super) struct Pending {
    pub peer: Peer,
    pub offer: Offer,
    pub number: String,
    candidate: Option<DigestBytes>,
    line: Vec<u8>,
}

impl Pending {
    pub fn new(offer: Offer, mut peer: Peer, control: bool) -> io::Result<Self> {
        let number = format!("{:06}", u32::from_be_bytes(*random::<4>()?) % 1_000_000);
        peer.queue(format!("PAIR {number} {}\n", mode(control)).as_bytes())?;
        peer.flush()?;
        Ok(Self {
            peer,
            offer,
            number,
            candidate: None,
            line: vec![],
        })
    }

    // Display the comparison only after the candidate has committed to its unique key.
    pub fn advance(&mut self) -> io::Result<bool> {
        self.peer.pump()?;
        let mut bytes = [0; 71];
        let count = self.peer.read(&mut bytes)?;
        if count == 0 {
            return Ok(false);
        }
        if self.candidate.is_some() || self.line.len() + count > 70 {
            return Err(invalid());
        }
        self.line.extend_from_slice(&bytes[..count]);
        if self.line.len() < 70 {
            return Ok(false);
        }
        let digest = str::from_utf8(&self.line)
            .ok()
            .and_then(|line| line.strip_prefix("SAVE "))
            .and_then(|line| line.strip_suffix('\n'))
            .ok_or_else(invalid)?;
        let hash: DigestBytes = decode(digest)?.try_into().map_err(|_| invalid())?;
        if self.offer.matches(&hash) {
            return Err(invalid());
        }
        self.candidate = Some(hash);
        Ok(true)
    }

    pub fn confirm(&mut self, code: &str, now: Instant) -> io::Result<DigestBytes> {
        if self.number != code || now >= self.offer.expires || self.advance()? {
            return Err(invalid());
        }
        self.candidate.take().ok_or_else(invalid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_name_and_one_opaque_invitation() {
        let start = Instant::now();
        for label in [
            String::new(),
            "ff".into(),
            "0".into(),
            "Af".into(),
            "20".into(),
            hex(b"\0a"),
            hex(b" x"),
            hex("a\u{202e}b".as_bytes()),
            "61".repeat(49),
        ] {
            assert!(Offer::new(Ipv4Addr::LOCALHOST, &[4; 32], &label, true, start).is_err());
        }
        let (offer, line) = Offer::new(Ipv4Addr::LOCALHOST, &[3; 32], "41", false, start).unwrap();
        let raw = line
            .split_once("&invite=")
            .unwrap()
            .1
            .strip_suffix("&mode=view&name=41\n")
            .unwrap();
        assert_eq!(raw.len(), 64);
        assert!(offer.matches(&Sha256::digest(decode(raw).unwrap()).into()));
        assert!(!offer.matches(&[3; 32]));
        assert_eq!(offer.expires - start, Duration::from_mins(2));
    }
}
