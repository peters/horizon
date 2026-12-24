//! Boundary validation for self-declared `Hello` client software metadata.
//!
//! `Hello.client_software` and `Hello.client_version` are untrusted network strings
//! used solely for home-side diagnostic logs. They must never participate in access
//! control, capability negotiation, or protocol branching.

/// Maximum accepted byte length for `Hello.client_software`.
pub const MAX_CLIENT_SOFTWARE_BYTES: usize = 32;

/// Maximum accepted byte length for `Hello.client_version`.
pub const MAX_CLIENT_VERSION_BYTES: usize = 64;

/// Default `Hello.client_software` name sent by the desktop Horizon binary.
pub const CLIENT_SOFTWARE_DESKTOP: &str = "horizon-desktop";

/// Default `Hello.client_software` name sent by a headless `horizon home` daemon.
pub const CLIENT_SOFTWARE_HOME: &str = "horizon-home";

/// Diagnostic log placeholder when a peer omits a client metadata field.
pub const CLIENT_INFO_UNKNOWN: &str = "unknown";

/// Diagnostic log placeholder when a peer sends a value that fails boundary validation.
pub const CLIENT_INFO_INVALID: &str = "invalid";

const fn is_allowed_client_info_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_' | b'+')
}

/// Validate a self-declared `Hello` client metadata string for structured logs.
///
/// - Empty (omitted by an older peer): returns [`CLIENT_INFO_UNKNOWN`] (`"unknown"`).
/// - Non-empty, within `max_bytes`, and using only ASCII `[A-Za-z0-9._+-]`: returns `raw`.
/// - Anything else (over limit, control characters, newlines, spaces, or non-ASCII):
///   returns [`CLIENT_INFO_INVALID`] (`"invalid"`), so untrusted raw bytes never reach logs.
#[must_use]
pub fn sanitize_client_info_for_log(raw: &str, max_bytes: usize) -> &str {
    if raw.is_empty() {
        return CLIENT_INFO_UNKNOWN;
    }
    if raw.len() <= max_bytes && raw.bytes().all(is_allowed_client_info_byte) {
        raw
    } else {
        CLIENT_INFO_INVALID
    }
}

/// Sanitize a `Hello` client metadata field in place at the wire boundary.
///
/// Absent (`""`) values stay empty to preserve wire round-trip compatibility with older peers.
/// Invalid non-empty values are replaced with [`CLIENT_INFO_INVALID`] before leaving the decoder.
pub(crate) fn sanitize_hello_client_field(value: &mut String, max_bytes: usize) {
    if !value.is_empty() && sanitize_client_info_for_log(value, max_bytes) == CLIENT_INFO_INVALID {
        *value = CLIENT_INFO_INVALID.to_string();
    }
}

#[cfg(test)]
mod tests {
    use prost::Message;

    use super::*;
    use crate::{
        DeviceRole, EnvelopePayload, Hello, PROTOCOL_VERSION, SyncEnvelope, decode_hello_frame, encode_envelope,
        validate_and_sanitize_hello,
    };

    /// Wire-compatible mirror of the legacy `Hello` message (fields 1..=8 only).
    #[derive(Clone, PartialEq, Message)]
    struct LegacyHello {
        #[prost(uint32, tag = "1")]
        protocol_version: u32,
        #[prost(string, tag = "2")]
        device_id: String,
        #[prost(string, tag = "3")]
        node_id: String,
        #[prost(string, tag = "4")]
        display_name: String,
        #[prost(uint32, tag = "5")]
        color_idx: u32,
        #[prost(enumeration = "DeviceRole", tag = "6")]
        role: i32,
        #[prost(string, repeated, tag = "7")]
        capabilities: Vec<String>,
        #[prost(string, tag = "8")]
        known_store_id: String,
    }

    #[derive(Clone, PartialEq, Message)]
    struct LegacySyncEnvelope {
        #[prost(message, optional, tag = "1")]
        hello: Option<LegacyHello>,
    }

    #[test]
    fn sanitize_client_info_accepts_valid_and_replaces_empty_or_hostile_values() {
        assert_eq!(
            sanitize_client_info_for_log("", MAX_CLIENT_SOFTWARE_BYTES),
            CLIENT_INFO_UNKNOWN
        );
        assert_eq!(
            sanitize_client_info_for_log("", MAX_CLIENT_VERSION_BYTES),
            CLIENT_INFO_UNKNOWN
        );
        assert_eq!(
            sanitize_client_info_for_log(CLIENT_SOFTWARE_DESKTOP, MAX_CLIENT_SOFTWARE_BYTES),
            "horizon-desktop"
        );
        assert_eq!(
            sanitize_client_info_for_log(CLIENT_SOFTWARE_HOME, MAX_CLIENT_SOFTWARE_BYTES),
            "horizon-home"
        );
        assert_eq!(
            sanitize_client_info_for_log("0.2.7+a1b2c3d", MAX_CLIENT_VERSION_BYTES),
            "0.2.7+a1b2c3d"
        );
        assert_eq!(
            sanitize_client_info_for_log("client_v2.0-rc1+build.9", MAX_CLIENT_VERSION_BYTES),
            "client_v2.0-rc1+build.9"
        );

        let exact_sw = "a".repeat(MAX_CLIENT_SOFTWARE_BYTES);
        assert_eq!(
            sanitize_client_info_for_log(&exact_sw, MAX_CLIENT_SOFTWARE_BYTES),
            exact_sw
        );
        let too_long_sw = "a".repeat(MAX_CLIENT_SOFTWARE_BYTES + 1);
        assert_eq!(
            sanitize_client_info_for_log(&too_long_sw, MAX_CLIENT_SOFTWARE_BYTES),
            CLIENT_INFO_INVALID
        );

        let exact_ver = "1".repeat(MAX_CLIENT_VERSION_BYTES);
        assert_eq!(
            sanitize_client_info_for_log(&exact_ver, MAX_CLIENT_VERSION_BYTES),
            exact_ver
        );
        let too_long_ver = "1".repeat(MAX_CLIENT_VERSION_BYTES + 1);
        assert_eq!(
            sanitize_client_info_for_log(&too_long_ver, MAX_CLIENT_VERSION_BYTES),
            CLIENT_INFO_INVALID
        );

        for hostile in [
            "horizon\nfake=1",
            "horizon\rfake",
            "horizon\0null",
            "horizon\x1b[31mred",
            "horizon desktop",
            "horizon\tdesktop",
            "horizon\"quoted\"",
            "horizon=1",
            "horizon/1",
            "horizon:1",
            "horizön",
        ] {
            assert_eq!(
                sanitize_client_info_for_log(hostile, MAX_CLIENT_VERSION_BYTES),
                CLIENT_INFO_INVALID,
                "expected invalid for {hostile:?}"
            );
        }
    }

    #[test]
    fn validate_hello_sanitizes_hostile_client_fields_and_preserves_empty() {
        let mut hello = Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: "away-1".into(),
            node_id: String::new(),
            display_name: "Away".into(),
            color_idx: 0,
            role: DeviceRole::Full as i32,
            capabilities: Vec::new(),
            known_store_id: String::new(),
            client_software: "bad\nline".into(),
            client_version: "0.2.7\r\ninjected".into(),
            ..Default::default()
        };
        let sanitized = validate_and_sanitize_hello(hello.clone()).expect("valid hello");
        assert_eq!(sanitized.client_software, CLIENT_INFO_INVALID);
        assert_eq!(sanitized.client_version, CLIENT_INFO_INVALID);

        hello.client_software.clear();
        hello.client_version.clear();
        let omitted = validate_and_sanitize_hello(hello).expect("omitted fields remain empty");
        assert!(omitted.client_software.is_empty());
        assert!(omitted.client_version.is_empty());
        assert_eq!(
            sanitize_client_info_for_log(&omitted.client_software, MAX_CLIENT_SOFTWARE_BYTES),
            CLIENT_INFO_UNKNOWN
        );
    }

    #[test]
    fn old_hello_bytes_decode_cleanly_on_new_home_as_empty_and_unknown() {
        let legacy = LegacySyncEnvelope {
            hello: Some(LegacyHello {
                protocol_version: PROTOCOL_VERSION,
                device_id: "away-legacy".into(),
                node_id: String::new(),
                display_name: "Legacy Away".into(),
                color_idx: 2,
                role: DeviceRole::Full as i32,
                capabilities: vec!["panel-file-fetch-v1".into()],
                known_store_id: "store-1".into(),
            }),
        };
        let bytes = legacy.encode_to_vec();
        let decoded = decode_hello_frame(&bytes).expect("new home accepts legacy Hello bytes");
        assert_eq!(decoded.protocol_version, PROTOCOL_VERSION);
        assert_eq!(decoded.device_id, "away-legacy");
        assert_eq!(decoded.display_name, "Legacy Away");
        assert_eq!(decoded.color_idx, 2);
        assert_eq!(decoded.role, DeviceRole::Full as i32);
        assert_eq!(decoded.capabilities, vec!["panel-file-fetch-v1"]);
        assert_eq!(decoded.known_store_id, "store-1");
        assert!(decoded.client_software.is_empty());
        assert!(decoded.client_version.is_empty());
        assert_eq!(
            sanitize_client_info_for_log(&decoded.client_software, MAX_CLIENT_SOFTWARE_BYTES),
            CLIENT_INFO_UNKNOWN
        );
        assert_eq!(
            sanitize_client_info_for_log(&decoded.client_version, MAX_CLIENT_VERSION_BYTES),
            CLIENT_INFO_UNKNOWN
        );
    }

    #[test]
    fn new_hello_bytes_decode_cleanly_on_old_home_ignoring_fields_9_and_10() {
        let env = SyncEnvelope {
            payload: Some(EnvelopePayload::Hello(Hello {
                protocol_version: PROTOCOL_VERSION,
                device_id: "away-new".into(),
                node_id: String::new(),
                display_name: "New Away".into(),
                color_idx: 1,
                role: DeviceRole::Full as i32,
                capabilities: vec!["panel-file-fetch-v1".into()],
                known_store_id: "store-2".into(),
                client_software: CLIENT_SOFTWARE_DESKTOP.into(),
                client_version: "0.2.7+deadbee".into(),
                ..Default::default()
            })),
        };
        let bytes = encode_envelope(&env).expect("encode new Hello");
        let legacy = LegacySyncEnvelope::decode(bytes.as_slice()).expect("old home ignores fields 9 and 10");
        let hello = legacy.hello.expect("hello payload present");
        assert_eq!(hello.protocol_version, PROTOCOL_VERSION);
        assert_eq!(hello.device_id, "away-new");
        assert_eq!(hello.display_name, "New Away");
        assert_eq!(hello.color_idx, 1);
        assert_eq!(hello.role, DeviceRole::Full as i32);
        assert_eq!(hello.capabilities, vec!["panel-file-fetch-v1"]);
        assert_eq!(hello.known_store_id, "store-2");
    }
}
