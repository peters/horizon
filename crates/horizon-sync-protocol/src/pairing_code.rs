use crate::{MAX_SYNC_TOKEN_BYTES, MIN_SYNC_TOKEN_BYTES, ProtocolValidationError, validate_token_format};

pub const PAIRING_CODE_ALPHABET: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
pub const SHORT_PAIRING_CODE_CHARS: usize = 8;
pub const MAX_PAIRING_CODE_FAILED_ATTEMPTS: u32 = 20;

/// Encode 40 bits (5 bytes) into canonical `XXXX-XXXX` short pairing code display form.
#[must_use]
pub fn encode_short_pairing_code(entropy: [u8; 5]) -> String {
    let bits = (u64::from(entropy[0]) << 32)
        | (u64::from(entropy[1]) << 24)
        | (u64::from(entropy[2]) << 16)
        | (u64::from(entropy[3]) << 8)
        | u64::from(entropy[4]);
    let mut out = String::with_capacity(SHORT_PAIRING_CODE_CHARS + 1);
    for idx in 0..SHORT_PAIRING_CODE_CHARS {
        if idx == 4 {
            out.push('-');
        }
        let shift = (SHORT_PAIRING_CODE_CHARS - 1 - idx) * 5;
        let symbol = usize::try_from((bits >> shift) & 0x1f).unwrap_or(0);
        out.push(char::from(PAIRING_CODE_ALPHABET[symbol]));
    }
    out
}

/// Decode a short pairing code (with or without hyphens, case-insensitive) back into its 5 entropy bytes.
///
/// # Errors
/// Returns [`ProtocolValidationError::InvalidPairingCode`] if `raw` is not a valid 8-character short code.
pub fn decode_short_pairing_code(raw: &str) -> Result<[u8; 5], ProtocolValidationError> {
    let canonical = normalize_short_pairing_code(raw)?;
    let mut bits = 0u64;
    for byte in canonical.bytes() {
        let pos = PAIRING_CODE_ALPHABET
            .binary_search(&byte)
            .map_err(|_| ProtocolValidationError::InvalidPairingCode("disallowed pairing code character"))?;
        bits = (bits << 5) | u64::try_from(pos).unwrap_or(0);
    }
    let bytes = bits.to_be_bytes();
    Ok([bytes[3], bytes[4], bytes[5], bytes[6], bytes[7]])
}

/// Format a canonical 8-character uppercase short pairing code as `XXXX-XXXX`.
///
/// # Errors
/// Returns [`ProtocolValidationError::InvalidPairingCode`] if `canonical_8` is not 8 characters from
/// [`PAIRING_CODE_ALPHABET`].
pub fn format_short_pairing_code(canonical_8: &str) -> Result<String, ProtocolValidationError> {
    let bytes = canonical_8.as_bytes();
    if bytes.len() != SHORT_PAIRING_CODE_CHARS || bytes.iter().any(|b| PAIRING_CODE_ALPHABET.binary_search(b).is_err())
    {
        return Err(ProtocolValidationError::InvalidPairingCode(
            "canonical short pairing code must be 8 unambiguous uppercase characters",
        ));
    }
    Ok(format!("{}-{}", &canonical_8[..4], &canonical_8[4..]))
}

/// Normalize a pairing code into its canonical hashing/comparison representation.
///
/// Short codes (8 characters from [`PAIRING_CODE_ALPHABET`] with optional `-` separators, case-insensitive)
/// normalize to the canonical 8-character uppercase string without hyphens. Legacy pairing tokens of length
/// `>= MIN_SYNC_TOKEN_BYTES` that satisfy [`validate_token_format`] are preserved trimmed.
///
/// # Errors
/// Returns [`ProtocolValidationError`] when `raw` is empty, oversized, malformed, or uses ambiguous characters
/// (`0`, `1`, `I`, `O`).
pub fn normalize_pairing_code(raw: &str) -> Result<String, ProtocolValidationError> {
    let trimmed = raw.trim_ascii();
    if trimmed.is_empty() {
        return Err(ProtocolValidationError::InvalidPairingCode(
            "pairing code must not be empty",
        ));
    }
    if trimmed.len() > MAX_SYNC_TOKEN_BYTES {
        return Err(ProtocolValidationError::FieldTooLong(
            "pairing_code",
            MAX_SYNC_TOKEN_BYTES,
        ));
    }
    if trimmed.len() >= MIN_SYNC_TOKEN_BYTES {
        validate_token_format(trimmed)
            .map_err(|_| ProtocolValidationError::InvalidPairingCode("invalid legacy pairing code format"))?;
        return Ok(trimmed.to_string());
    }
    normalize_short_pairing_code(trimmed)
}

/// Validate a pairing code and return its canonical normalized form.
///
/// # Errors
/// Returns [`ProtocolValidationError`] if `raw` is neither a valid short pairing code nor a valid legacy token.
pub fn validate_pairing_code_format(raw: &str) -> Result<String, ProtocolValidationError> {
    normalize_pairing_code(raw)
}

fn normalize_short_pairing_code(raw: &str) -> Result<String, ProtocolValidationError> {
    let trimmed = raw.trim_ascii();
    if trimmed.is_empty() || trimmed.len() >= MIN_SYNC_TOKEN_BYTES {
        return Err(ProtocolValidationError::InvalidPairingCode(
            "short pairing code must contain 8 characters",
        ));
    }
    if !trimmed.bytes().all(|b| b == b'-' || b.is_ascii_alphanumeric()) {
        return Err(ProtocolValidationError::InvalidPairingCode(
            "pairing code contains invalid characters",
        ));
    }
    let mut buf = [0u8; SHORT_PAIRING_CODE_CHARS];
    let mut len = 0usize;
    for byte in trimmed.bytes().filter(|&b| b != b'-') {
        if len >= SHORT_PAIRING_CODE_CHARS {
            return Err(ProtocolValidationError::InvalidPairingCode(
                "short pairing code must contain 8 characters",
            ));
        }
        let upper = byte.to_ascii_uppercase();
        if PAIRING_CODE_ALPHABET.binary_search(&upper).is_err() {
            return Err(ProtocolValidationError::InvalidPairingCode(
                "pairing code contains ambiguous characters (0, 1, I, O are disallowed)",
            ));
        }
        buf[len] = upper;
        len += 1;
    }
    if len != SHORT_PAIRING_CODE_CHARS {
        return Err(ProtocolValidationError::InvalidPairingCode(
            "short pairing code must contain 8 characters",
        ));
    }
    Ok(buf.into_iter().map(char::from).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alphabet_is_32_sorted_unambiguous_ascii_chars() {
        assert_eq!(PAIRING_CODE_ALPHABET.len(), 32);
        assert!(PAIRING_CODE_ALPHABET.windows(2).all(|w| w[0] < w[1]));
        for forbidden in *b"01IO" {
            assert!(!PAIRING_CODE_ALPHABET.contains(&forbidden));
        }
    }

    #[test]
    fn forty_bit_encode_decode_roundtrips_extremes_and_samples() {
        let cases = [
            ([0x00, 0x00, 0x00, 0x00, 0x00], "2222-2222", "22222222"),
            ([0xff, 0xff, 0xff, 0xff, 0xff], "ZZZZ-ZZZZ", "ZZZZZZZZ"),
            ([0x00, 0x44, 0x64, 0x29, 0xc7], "2348-ACG9", "2348ACG9"),
        ];
        for (entropy, display, canonical) in cases {
            assert_eq!(encode_short_pairing_code(entropy), display);
            assert_eq!(decode_short_pairing_code(display), Ok(entropy));
            assert_eq!(format_short_pairing_code(canonical), Ok(display.into()));
        }

        let mut state = 0x1234_5678_9abc_def0_u64;
        for _ in 0..512 {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            let b = state.to_be_bytes();
            let entropy = [b[3], b[4], b[5], b[6], b[7]];
            let display = encode_short_pairing_code(entropy);
            assert_eq!(display.len(), 9);
            assert_eq!(&display[4..5], "-");
            let lower_no_dash = display.replace('-', "").to_ascii_lowercase();
            assert_eq!(decode_short_pairing_code(&display), Ok(entropy));
            assert_eq!(decode_short_pairing_code(&lower_no_dash), Ok(entropy));
            let canonical = normalize_pairing_code(&lower_no_dash).expect("normalize");
            assert_eq!(format_short_pairing_code(&canonical), Ok(display));
        }
    }

    #[test]
    fn normalize_accepts_case_and_hyphen_variants_and_legacy_tokens_while_rejecting_ambiguous_chars() {
        for input in ["ABCD-2345", "abcd-2345", "ABCD2345", "abcd2345", "  ab-cd-23-45\n"] {
            assert_eq!(normalize_pairing_code(input).as_deref(), Ok("ABCD2345"));
            assert_eq!(validate_pairing_code_format(input).as_deref(), Ok("ABCD2345"));
        }

        let legacy = "pair_0123456789abcdef";
        assert_eq!(normalize_pairing_code(legacy).as_deref(), Ok(legacy));
        assert!(decode_short_pairing_code(legacy).is_err());
        assert!(format_short_pairing_code(legacy).is_err());

        for bad in [
            "",
            "   ",
            "ABCD-234",
            "ABCD-23456",
            "0BCD-2345",
            "1BCD-2345",
            "IBCD-2345",
            "OBCD-2345",
            "obcd2345",
            "ibcd2345",
            "ABCD_2345",
            "ABCD 2345",
            "short_legacy_15",
        ] {
            assert!(normalize_pairing_code(bad).is_err(), "expected rejection for {bad:?}");
        }
        assert!(format_short_pairing_code("abcd2345").is_err());
        assert!(format_short_pairing_code("ABCD-2345").is_err());
    }
}
